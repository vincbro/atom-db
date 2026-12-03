use std::{
    num::NonZeroUsize,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use atom_core::{DatabaseId, Lock, Message, RouteHash, Schema, Version};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::{Mutex, mpsc},
    task::JoinHandle,
    time,
};

use crate::{
    guard::{Guard, Ticket},
    lease::{Lease, Policy},
    routing::Routing,
};

mod error;
pub use error::{Error, Result};

/// How a client learns about a new schema. It is the only difference between the
/// two systems: the router, the messages, the installer and the lookup are shared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// One connection the router writes every new schema to. A lookup never
    /// leaves the process. The client renews its lease while the router answers,
    /// reconnects when it does not, and follows `policy` when the lease runs out.
    Push { policy: Policy },
    /// A version check against the router before every lookup, over a pool of
    /// connections. The router answers with the schema only if the client is behind.
    Pull { connections: NonZeroUsize },
}

/// A connection to the router and the routing schema it keeps current.
///
/// A push client holds a task that reads the schemas the router sends, installs
/// each and acks it, renews the lease and reconnects when the connection is lost.
/// A pull client holds a pool of connections, and `lookup` asks
/// the router whether its version is current first.
///
/// Invariants, which hold after every call and which a debug build checks:
/// - `routing` is the one schema every lookup answers from and the only one the
///   connection installs into, so the version a lookup sees never goes down.
/// - A push client has one connection at a time, read by one task that ends with
///   the client, and a pull client has at least one connection.
#[derive(Debug)]
pub struct Client {
    routing: Arc<Routing>,
    guard: Arc<Guard>,
    updates: Updates,
}

/// A write that may go on: the database it belongs on, and its place in flight.
///
/// While it is held a lock on its area waits for it. Drop it when the write is done.
#[derive(Debug)]
pub struct Write<'client> {
    database: DatabaseId,
    _ticket: Ticket<'client>,
}

impl Write<'_> {
    /// The database the write goes to, looked up after any lock on its area ended.
    #[must_use]
    pub fn database(&self) -> DatabaseId {
        self.database
    }
}

#[derive(Debug)]
enum Updates {
    Push {
        task: JoinHandle<()>,
        held: Arc<Held>,
        policy: Policy,
    },
    Pull {
        links: Box<[Mutex<Link>]>,
        next: AtomicUsize,
        address: Box<str>,
    },
}

impl Client {
    /// Connects to the router at `address` and fetches the schema it holds. A
    /// push client says `Hello` and is pushed every later schema. A pull client
    /// asks with a `Check` and is not registered.
    pub async fn connect(address: &str, mode: Mode) -> Result<Self> {
        match mode {
            Mode::Push { policy } => Self::connect_push(address, policy).await,
            Mode::Pull { connections } => Self::connect_pull(address, connections).await,
        }
    }

    async fn connect_push(address: &str, policy: Policy) -> Result<Self> {
        let mut link = Link::connect(address).await?;
        let sent = Instant::now();
        let Greeting {
            ttl_ms,
            schema,
            locks,
        } = link.greet().await?;
        let guard = Arc::new(Guard::new(schema.lock_bits()));
        let routing = Arc::new(Routing::new(schema));
        let (outbox, queued) = mpsc::unbounded_channel();
        let held = Arc::new(Held::new(sent, ttl_ms, Arc::clone(&guard), outbox));
        link.send(&Message::Ack {
            version: routing.version(),
        })
        .await?;
        // held before the client is returned, so no write can start ahead of them
        for (lock, timeout_ms) in locks {
            hold(lock, timeout_ms, &held);
        }
        let task = tokio::spawn(listen(
            address.into(),
            link,
            queued,
            Arc::clone(&routing),
            Arc::clone(&held),
        ));
        let client = Self {
            routing,
            guard,
            updates: Updates::Push { task, held, policy },
        };
        client.check_invariants();
        Ok(client)
    }

    async fn connect_pull(address: &str, connections: NonZeroUsize) -> Result<Self> {
        let mut first = Link::connect(address).await?;
        let check = Message::Check {
            version: Version(0),
        };
        let Message::Schema { schema, .. } = first.ask(&check).await? else {
            return Err(Error::Unexpected);
        };
        let mut links = vec![Mutex::new(first)];
        for _ in 1..connections.get() {
            links.push(Mutex::new(Link::connect(address).await?));
        }
        let client = Self {
            guard: Arc::new(Guard::new(schema.lock_bits())),
            routing: Arc::new(Routing::new(schema)),
            updates: Updates::Pull {
                links: links.into(),
                next: AtomicUsize::new(0),
                address: address.into(),
            },
        };
        client.check_invariants();
        Ok(client)
    }

    /// The database a customer with this hash lives on. A push client answers
    /// from its local schema. A pull client asks the router first, and installs
    /// the schema it gets back if it was behind. A strict push client whose lease
    /// has run out refuses.
    pub async fn lookup(&self, hash: RouteHash) -> Result<DatabaseId> {
        self.ready().await?;
        Ok(self.routing.lookup(hash))
    }

    /// Starts a write for a customer with this hash. It waits while a lock holds the
    /// hash's cell, counts itself in flight, and only then looks the database up, so
    /// a write that waited lands on the owner the unlock named. A push client whose
    /// lease has run out refuses, a soft one too.
    pub async fn write(&self, hash: RouteHash) -> Result<Write<'_>> {
        self.ready_to_write().await?;
        let ticket = self.guard.enter(hash).await;
        // the lease may have run out while the write waited at a lock
        self.check_lease()?;
        Ok(Write {
            database: self.routing.lookup(hash),
            _ticket: ticket,
        })
    }

    /// The range locks this client holds, and the writes in flight in them.
    #[must_use]
    pub fn guard(&self) -> &Arc<Guard> {
        &self.guard
    }

    /// A write needs a running lease under either policy: the router stops waiting for
    /// a client once its lease ends, so a move may be going on without it.
    async fn ready_to_write(&self) -> Result<()> {
        self.ready().await?;
        self.check_lease()
    }

    fn check_lease(&self) -> Result<()> {
        if self.is_leased() {
            Ok(())
        } else {
            Err(Error::LeaseExpired)
        }
    }

    /// What a pull client does before it answers, and a strict push client checks.
    async fn ready(&self) -> Result<()> {
        match &self.updates {
            Updates::Pull {
                links,
                next,
                address,
            } => self.refresh(links, next, address).await,
            Updates::Push {
                held,
                policy: Policy::Strict,
                ..
            } if !held.lease.runs_at(held.now_ms()) => Err(Error::LeaseExpired),
            Updates::Push { .. } => Ok(()),
        }
    }

    /// Whether a push client's lease runs. A pull client has none, so it says yes.
    #[must_use]
    pub fn is_leased(&self) -> bool {
        match &self.updates {
            Updates::Push { held, .. } => held.lease.runs_at(held.now_ms()),
            Updates::Pull { .. } => true,
        }
    }

    /// The local routing schema, for a caller that wants the lookup alone.
    #[must_use]
    pub fn routing(&self) -> &Arc<Routing> {
        &self.routing
    }

    /// Whether a push client still has its connection. A pull client has none to lose
    /// between lookups, so it always says yes.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        match &self.updates {
            Updates::Push { held, .. } => held.connected.load(Ordering::Relaxed),
            Updates::Pull { .. } => true,
        }
    }

    /// Does nothing in a release build.
    fn check_invariants(&self) {
        if !cfg!(debug_assertions) {
            return;
        }
        if let Updates::Pull { links, .. } = &self.updates {
            assert!(
                !links.is_empty(),
                "a pull client has a connection to ask on"
            );
        }
    }

    async fn refresh(
        &self,
        links: &[Mutex<Link>],
        next: &AtomicUsize,
        address: &str,
    ) -> Result<()> {
        let turn = next.fetch_add(1, Ordering::Relaxed) % links.len().max(1);
        let link = links.get(turn).ok_or(Error::NoConnections)?;
        let check = Message::Check {
            version: self.routing.version(),
        };
        let mut link = link.lock().await;
        let answer = link.ask(&check).await;
        if answer.is_err()
            && let Ok(fresh) = Link::connect(address).await
        {
            // the router went away and came back: this lookup fails, the next one works
            *link = fresh;
        }
        match answer? {
            Message::Current => Ok(()),
            Message::Schema { schema, .. } => {
                // another lookup may have installed it first, which is fine
                drop(self.routing.install(schema));
                Ok(())
            }
            _ => Err(Error::Unexpected),
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if let Updates::Push { task, .. } = &self.updates {
            task.abort();
        }
    }
}

/// One TCP connection to the router and the bytes read from it that are not a whole
/// message yet. Its buffers are kept, so a check allocates nothing once it is warm.
#[derive(Debug)]
struct Link {
    stream: TcpStream,
    read: Vec<u8>,
    write: Vec<u8>,
}

/// What the router answers a new client's `Hello` with.
#[derive(Debug)]
struct Greeting {
    ttl_ms: u32,
    schema: Schema,
    /// The locks held when the client connected, each with its timeout.
    locks: Vec<(Lock, u32)>,
}

impl Link {
    async fn connect(address: &str) -> Result<Self> {
        let stream = TcpStream::connect(address).await?;
        stream.set_nodelay(true)?;
        Ok(Self {
            stream,
            read: Vec::with_capacity(4096),
            write: Vec::with_capacity(64),
        })
    }

    async fn send(&mut self, message: &Message) -> Result<()> {
        self.write.clear();
        message.extend_frame(&mut self.write)?;
        self.stream.write_all(&self.write).await?;
        Ok(())
    }

    async fn receive(&mut self) -> Result<Message> {
        loop {
            if let Some((message, used)) = Message::decode(&self.read)? {
                self.read.drain(..used);
                return Ok(message);
            }
            if self.stream.read_buf(&mut self.read).await? == 0 {
                return Err(Error::Closed);
            }
        }
    }

    /// Says `Hello` with no version and reads up to the schema, which the router
    /// sends after the locks it holds.
    async fn greet(&mut self) -> Result<Greeting> {
        self.send(&Message::Hello {
            version: Version(0),
        })
        .await?;
        let mut locks = Vec::new();
        loop {
            match self.receive().await? {
                Message::Lock { lock, timeout_ms } => locks.push((lock, timeout_ms)),
                Message::Schema { ttl_ms, schema } => {
                    return Ok(Greeting {
                        ttl_ms,
                        schema,
                        locks,
                    });
                }
                _ => return Err(Error::Unexpected),
            }
        }
    }

    /// Sends one message and waits for the router's answer to it.
    async fn ask(&mut self, message: &Message) -> Result<Message> {
        self.send(message).await?;
        self.receive().await
    }
}

/// What a push client shares with its connection task: the lease, the clock it is
/// counted on and whether a connection is up. The lease's end only goes up, which
/// `Lease` keeps and fuzzes itself.
#[derive(Debug)]
struct Held {
    lease: Lease,
    started: Instant,
    ttl_ms: AtomicU32,
    connected: AtomicBool,
    guard: Arc<Guard>,
    /// What a task that waits on a lock sends the router, through the connection task.
    outbox: mpsc::UnboundedSender<Message>,
}

impl Held {
    /// A client that sent its first request at `sent` and was granted `ttl_ms`.
    fn new(
        sent: Instant,
        ttl_ms: u32,
        guard: Arc<Guard>,
        outbox: mpsc::UnboundedSender<Message>,
    ) -> Self {
        let held = Self {
            lease: Lease::new(),
            started: sent,
            ttl_ms: AtomicU32::new(ttl_ms),
            connected: AtomicBool::new(true),
            guard,
            outbox,
        };
        held.lease.grant(0, ttl_ms);
        held
    }

    fn now_ms(&self) -> u64 {
        millis(self.started, Instant::now())
    }

    /// Counts a lease from `from`, which is when the request for it was sent.
    fn grant(&self, from: Instant, ttl_ms: u32) {
        self.ttl_ms.store(ttl_ms, Ordering::Relaxed);
        self.lease.grant(millis(self.started, from), ttl_ms);
    }
}

fn millis(from: Instant, to: Instant) -> u64 {
    u64::try_from(to.saturating_duration_since(from).as_millis()).unwrap_or(u64::MAX)
}

/// How long a push client waits between attempts to reach the router again.
const RECONNECT_PAUSE: Duration = Duration::from_millis(100);

/// A lease is renewed this many times before it runs out.
const RENEWALS_PER_LEASE: u32 = 3;

/// What a push client does for as long as it exists: install every schema the router
/// sends and ack it, renew the lease, and when the connection is lost say `Hello`
/// again with the version it holds.
async fn listen(
    address: Box<str>,
    mut link: Link,
    mut queued: mpsc::UnboundedReceiver<Message>,
    routing: Arc<Routing>,
    held: Arc<Held>,
) {
    let mut asked = Instant::now();
    loop {
        serve(&mut link, &mut queued, asked, &routing, &held).await;
        held.connected.store(false, Ordering::Relaxed);
        (link, asked) = reconnect(&address, &routing).await;
        held.connected.store(true, Ordering::Relaxed);
    }
}

/// Reads from `link` and renews the lease until the connection fails. `asked` is
/// when the last request for a lease was sent.
async fn serve(
    link: &mut Link,
    queued: &mut mpsc::UnboundedReceiver<Message>,
    mut asked: Instant,
    routing: &Routing,
    held: &Held,
) {
    let mut renewed = asked;
    loop {
        let every = renew_every(held);
        tokio::select! {
            message = link.receive() => {
                let Ok(message) = message else { return };
                if take(message, link, asked, routing, held).await.is_err() {
                    return;
                }
            }
            Some(message) = queued.recv() => {
                if link.send(&message).await.is_err() {
                    return;
                }
            }
            () = time::sleep_until(time::Instant::from_std(renewed + every)) => {
                renewed = Instant::now();
                asked = renewed;
                if link.send(&Message::Renew).await.is_err() {
                    return;
                }
            }
        }
    }
}

/// Acts on one message from the router: install a schema and ack it, or count a
/// renewal from when it was asked. Fails when the ack cannot be sent.
async fn take(
    message: Message,
    link: &mut Link,
    asked: Instant,
    routing: &Routing,
    held: &Held,
) -> Result<()> {
    match message {
        Message::Schema { ttl_ms, schema } => {
            held.grant(Instant::now(), ttl_ms);
            if let Ok(version) = routing.install(schema) {
                link.send(&Message::Ack { version }).await?;
            }
        }
        Message::Current => held.grant(asked, held.ttl_ms.load(Ordering::Relaxed)),
        Message::Lock { lock, timeout_ms } => hold(lock, timeout_ms, held),
        Message::Unlock { id, ttl_ms, schema } => {
            held.grant(Instant::now(), ttl_ms);
            // the schema first, so a write that waited looks up the new owner
            let version = routing
                .install(schema)
                .unwrap_or_else(|_| routing.version());
            // a lock this client does not hold is not an error: the ack is still due
            if held.guard.release(id).is_ok() {
                let waited = held.guard.take_waited();
                link.send(&Message::Released { id, held: waited }).await?;
            }
            link.send(&Message::Ack { version }).await?;
        }
        _ => {}
    }
    Ok(())
}

/// Holds `lock` now, so an `Unlock` that follows always finds it, and says
/// `LockConfirm` once no write is in flight in its area. The lock is let go after
/// `timeout_ms` if no `Unlock` has done it.
fn hold(lock: Lock, timeout_ms: u32, held: &Held) {
    // sent again after a reconnect: it is held and timed already, only the answer is due
    if held.guard.locks().contains(&lock) {
        confirm_once_drained(lock, held);
        return;
    }
    // a lock that cannot be held is not confirmed, and the router's own timeout ends the move
    if held.guard.hold(lock).is_err() {
        return;
    }
    let guard = Arc::clone(&held.guard);
    let outbox = held.outbox.clone();
    tokio::spawn(async move {
        let deadline = time::sleep(Duration::from_millis(u64::from(timeout_ms)));
        tokio::pin!(deadline);
        tokio::select! {
            () = guard.drained(&lock) => {
                drop(outbox.send(Message::LockConfirm { id: lock.id }));
                deadline.await;
            }
            () = &mut deadline => {}
        }
        // after an `Unlock` the lock is gone already, and this fails harmlessly
        if guard.release(lock.id).is_ok() {
            // no unlock came, so these waits belong to no move that will report them
            guard.take_waited();
        }
    });
}

/// Says `LockConfirm` for a lock that is already held, once nothing is in flight in it.
fn confirm_once_drained(lock: Lock, held: &Held) {
    let guard = Arc::clone(&held.guard);
    let outbox = held.outbox.clone();
    tokio::spawn(async move {
        guard.drained(&lock).await;
        drop(outbox.send(Message::LockConfirm { id: lock.id }));
    });
}

fn renew_every(held: &Held) -> Duration {
    let ttl = u64::from(held.ttl_ms.load(Ordering::Relaxed) / RENEWALS_PER_LEASE);
    Duration::from_millis(ttl.max(1))
}

/// Tries until the router answers, and returns the connection that has said `Hello`
/// with the version held, and when. The router sends a schema only if the client is
/// behind, and the `Renew` that follows gets the lease back either way.
async fn reconnect(address: &str, routing: &Routing) -> (Link, Instant) {
    loop {
        time::sleep(RECONNECT_PAUSE).await;
        let Ok(mut link) = Link::connect(address).await else {
            continue;
        };
        let asked = Instant::now();
        let hello = Message::Hello {
            version: routing.version(),
        };
        if link.send(&hello).await.is_ok() && link.send(&Message::Renew).await.is_ok() {
            return (link, asked);
        }
    }
}
