//! A TCP server around the router: one task per connection, speaking the frames of
//! [`atom_core::wire`].
//!
//! A client that says `Hello` is registered for **pushes**: every schema the server
//! installs is sent to it without being asked. A client that only sends `Check` is
//! never pushed to, which is how the pull model uses the same router.

use std::{
    collections::HashMap,
    fmt::{self, Debug, Formatter},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use atom_core::{Area, Message, Reason, Schema, Version};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{Notify, mpsc},
    time,
};

use crate::{
    client::ClientId,
    journal::{MoveId, MoveRecord, MoveStep},
    router::{Frame, Router},
    store::Store,
};

mod error;
#[cfg(test)]
mod fuzz;
pub use error::{Error, Result};

/// Past this many registered clients the invariant check is skipped.
const CHECK_LIMIT: usize = 256;

type PushSender = mpsc::UnboundedSender<Frame>;

/// What every connection task shares.
struct Shared<S: Store> {
    router: Mutex<Router<S>>,
    pushes: Mutex<HashMap<ClientId, PushSender>>,
    next_client: AtomicU64,
    acked: Notify,
    started: Instant,
}

/// What a wait on the clients still needs.
enum Waiting {
    Nothing,
    Answer,
    /// An answer, or the end of the lease of a client that has gone.
    AnswerOrLease {
        ends_ms: u64,
    },
}

/// The router on a TCP socket.
///
/// The router sits behind one mutex, and every call that takes it holds it for a
/// few nanoseconds and never across an `.await`. A schema that is installed is
/// handed to the connection of every registered client, which writes it.
///
/// Invariants, which hold after every call, failed ones included, and which a debug
/// build checks:
/// - Every client registered for pushes has a record in the router. A client is
///   registered while the router lock is held, so a schema installed next reaches
///   it, and it leaves the registry before its record is dropped.
/// - The router is locked before the registry and never the other way round, so
///   the two cannot deadlock.
pub struct Server<S: Store> {
    shared: Arc<Shared<S>>,
}

impl<S: Store> Debug for Server<S> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("Server").finish_non_exhaustive()
    }
}

impl<S: Store + Send + 'static> Server<S> {
    #[must_use]
    pub fn new(router: Router<S>) -> Self {
        Self {
            shared: Arc::new(Shared {
                router: Mutex::new(router),
                pushes: Mutex::new(HashMap::new()),
                next_client: AtomicU64::new(1),
                acked: Notify::new(),
                started: Instant::now(),
            }),
        }
    }

    /// Accepts connections for as long as the listener works.
    pub async fn serve(&self, listener: TcpListener) -> Result<()> {
        loop {
            let (stream, _) = listener.accept().await?;
            stream.set_nodelay(true)?;
            let shared = Arc::clone(&self.shared);
            tokio::spawn(async move {
                // a client that goes away or sends garbage only ends its own connection
                drop(connection(shared, stream).await);
            });
        }
    }

    /// The version the router is at.
    #[must_use]
    pub fn version(&self) -> Version {
        lock(&self.shared.router).schema().version()
    }

    /// A copy of the schema the router is at, to build the next one from.
    #[must_use]
    pub fn schema(&self) -> Schema {
        lock(&self.shared.router).schema().clone()
    }

    /// How many clients are registered for pushes.
    #[must_use]
    pub fn pushed_clients(&self) -> usize {
        lock(&self.shared.pushes).len()
    }

    /// Makes `schema` the current version and hands it to every client that is
    /// registered for pushes. Returns the moment it was handed over, which
    /// [`Server::wait_until_acked`] measures from.
    pub fn install(&self, schema: Schema) -> Result<Instant> {
        let now_ms = self.shared.now_ms();
        let mut router = lock(&self.shared.router);
        router.install(schema, now_ms)?;
        let pushes = lock(&self.shared.pushes);
        for (client, push) in pushes.iter() {
            let frame = router.schema_for(*client, now_ms)?;
            // a client whose connection just ended is dropped by its own task
            drop(push.send(frame));
        }
        check_invariants(&router, &pushes);
        Ok(Instant::now())
    }

    /// Starts a move that holds `area`. Nothing is sent: the copy happens first.
    pub fn begin_move(&self, area: Area, reason: Reason) -> Result<MoveRecord> {
        let now_ms = self.shared.now_ms();
        Ok(lock(&self.shared.router).begin_move(area, reason, now_ms)?)
    }

    /// Moves move `id` on to `step`, which is stored before this returns. The unlock
    /// has its own call, [`Server::unlock`].
    pub fn advance_move(&self, id: MoveId, step: MoveStep) -> Result<()> {
        let now_ms = self.shared.now_ms();
        Ok(lock(&self.shared.router).advance_move(id, step, now_ms)?)
    }

    /// Asks every client registered for pushes to hold the area of move `id` for at
    /// most `timeout_ms`, and journals that the move is locked.
    pub fn lock(&self, id: MoveId, timeout_ms: u32) -> Result<()> {
        let now_ms = self.shared.now_ms();
        let mut router = lock(&self.shared.router);
        router.advance_move(id, MoveStep::Locked, now_ms)?;
        let frame = router.lock_frame(id, timeout_ms)?;
        for push in lock(&self.shared.pushes).values() {
            drop(push.send(Arc::clone(&frame)));
        }
        Ok(())
    }

    /// Waits until every client registered for pushes has confirmed the lock of move
    /// `id`, which is when none of them has a write in flight in its area.
    pub async fn wait_confirmed(&self, id: MoveId) -> Duration {
        let started = Instant::now();
        self.wait_until(|router| router.unconfirmed(id).next().is_none())
            .await;
        started.elapsed()
    }

    /// The writes that waited at the lock of move `id`. Complete for the clients that
    /// have acked the unlock.
    #[must_use]
    pub fn held_writes(&self, id: MoveId) -> u64 {
        lock(&self.shared.router).held_writes(id)
    }

    /// Ends the lock of move `id` by switching to `schema`, which every client
    /// registered for pushes is sent with the unlock. Returns the moment it was
    /// handed over, which [`Server::wait_until_acked`] measures from.
    pub fn unlock(&self, id: MoveId, schema: Schema) -> Result<Instant> {
        let now_ms = self.shared.now_ms();
        let mut router = lock(&self.shared.router);
        let frame = router.unlock(id, schema, now_ms)?;
        let pushes = lock(&self.shared.pushes);
        for client in pushes.keys() {
            // the unlock carries a lease, like a schema does
            router.renew(*client, now_ms)?;
        }
        for push in pushes.values() {
            drop(push.send(Arc::clone(&frame)));
        }
        check_invariants(&router, &pushes);
        Ok(Instant::now())
    }

    /// Waits until every registered client has acked the current version, and says
    /// how long that took after `sent`.
    pub async fn wait_until_acked(&self, sent: Instant) -> Duration {
        self.wait_until(|router| router.clients_behind().next().is_none())
            .await;
        sent.elapsed()
    }

    /// Waits until `done` holds, looking again when a client answers or goes, and when
    /// the lease of one that has gone ends.
    async fn wait_until(&self, done: impl Fn(&Router<S>) -> bool) {
        loop {
            let waiting = self.waiting_for(&done);
            let answered = self.shared.acked.notified();
            match waiting {
                Waiting::Nothing => return,
                Waiting::Answer => answered.await,
                Waiting::AnswerOrLease { ends_ms } => {
                    let left = ends_ms.saturating_sub(self.shared.now_ms());
                    drop(time::timeout(Duration::from_millis(left), answered).await);
                }
            }
        }
    }

    fn waiting_for(&self, done: impl Fn(&Router<S>) -> bool) -> Waiting {
        let mut router = lock(&self.shared.router);
        router.expire(self.shared.now_ms());
        if done(&router) {
            return Waiting::Nothing;
        }
        router
            .next_expiry_ms()
            .map_or(Waiting::Answer, |ends_ms| Waiting::AnswerOrLease {
                ends_ms,
            })
    }
}

impl<S: Store> Shared<S> {
    fn now_ms(&self) -> u64 {
        u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// What the router says to one message. A `Hello` also registers the client for pushes.
    fn answer(
        &self,
        client: ClientId,
        message: &Message,
        push: &PushSender,
    ) -> Result<Option<Frame>> {
        let now_ms = self.now_ms();
        let mut router = lock(&self.router);
        let reply = self.dispatch(&mut router, client, message, push, now_ms);
        check_invariants(&router, &lock(&self.pushes));
        reply
    }

    fn dispatch(
        &self,
        router: &mut Router<S>,
        client: ClientId,
        message: &Message,
        push: &PushSender,
        now_ms: u64,
    ) -> Result<Option<Frame>> {
        if let Message::Hello { version } = message {
            let reply = router.hello(client, *version, now_ms)?;
            // registered while the router is held, so a schema installed next is pushed to it
            lock(&self.pushes).insert(client, push.clone());
            return Ok(after_locks(router, reply));
        }
        let reply = router.handle(client, message, now_ms)?;
        if matches!(message, Message::Ack { .. } | Message::LockConfirm { .. }) {
            self.acked.notify_one();
        }
        Ok(reply)
    }
}

/// The answer to a `Hello` with the locks held now ahead of it, as one run of frames.
fn after_locks<S: Store>(router: &Router<S>, reply: Option<Frame>) -> Option<Frame> {
    if router.held_locks().next().is_none() {
        return reply;
    }
    let frames = router.held_locks().chain(&reply);
    Some(frames.flat_map(|frame| frame.iter().copied()).collect())
}

/// Does nothing in a release build, and nothing past [`CHECK_LIMIT`] clients.
fn check_invariants<S: Store>(router: &Router<S>, pushes: &HashMap<ClientId, PushSender>) {
    if !cfg!(debug_assertions) || pushes.len() > CHECK_LIMIT {
        return;
    }
    for client in pushes.keys() {
        assert!(
            router.lease_end_ms(*client).is_some(),
            "a client registered for pushes has a record in the router"
        );
    }
}

/// Never panics on a poisoned lock: the state a panicked handler left is still the
/// router's state, and the next call checks its own invariants.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn connection<S: Store + Send + 'static>(
    shared: Arc<Shared<S>>,
    mut stream: TcpStream,
) -> Result<()> {
    let client = ClientId(shared.next_client.fetch_add(1, Ordering::Relaxed));
    let (push, mut pushed) = mpsc::unbounded_channel();
    let result = converse(&shared, client, &push, &mut pushed, &mut stream).await;
    lock(&shared.pushes).remove(&client);
    let now_ms = shared.now_ms();
    lock(&shared.router).disconnect(client, now_ms);
    shared.acked.notify_one();
    result
}

async fn converse<S: Store>(
    shared: &Shared<S>,
    client: ClientId,
    push: &PushSender,
    pushed: &mut mpsc::UnboundedReceiver<Frame>,
    stream: &mut TcpStream,
) -> Result<()> {
    let mut buffer = Vec::with_capacity(4096);
    loop {
        tokio::select! {
            read = stream.read_buf(&mut buffer) => {
                if read? == 0 {
                    return Ok(());
                }
                answer_all(shared, client, push, stream, &mut buffer).await?;
            }
            Some(frame) = pushed.recv() => stream.write_all(&frame).await?,
        }
    }
}

/// Answers every whole message in `buffer` and drops them from it.
async fn answer_all<S: Store>(
    shared: &Shared<S>,
    client: ClientId,
    push: &PushSender,
    stream: &mut TcpStream,
    buffer: &mut Vec<u8>,
) -> Result<()> {
    while let Some((message, used)) = Message::decode(buffer)? {
        buffer.drain(..used);
        if let Some(reply) = shared.answer(client, &message, push)? {
            stream.write_all(&reply).await?;
        }
    }
    Ok(())
}
