use std::{
    num::NonZeroUsize,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use atom_core::{DatabaseId, Message, RouteHash, Version};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::Mutex,
    task::JoinHandle,
    time,
};

use crate::{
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
    updates: Updates,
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
        let hello = Message::Hello {
            version: Version(0),
        };
        let sent = Instant::now();
        let Message::Schema { ttl_ms, schema } = link.ask(&hello).await? else {
            return Err(Error::Unexpected);
        };
        let routing = Arc::new(Routing::new(schema));
        let held = Arc::new(Held::new(sent, ttl_ms));
        link.send(&Message::Ack {
            version: routing.version(),
        })
        .await?;
        let task = tokio::spawn(listen(
            address.into(),
            link,
            Arc::clone(&routing),
            Arc::clone(&held),
        ));
        let client = Self {
            routing,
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
        match &self.updates {
            Updates::Pull {
                links,
                next,
                address,
            } => self.refresh(links, next, address).await?,
            Updates::Push {
                held,
                policy: Policy::Strict,
                ..
            } if !held.lease.runs_at(held.now_ms()) => return Err(Error::LeaseExpired),
            Updates::Push { .. } => {}
        }
        Ok(self.routing.lookup(hash))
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
}

impl Held {
    /// A client that sent its first request at `sent` and was granted `ttl_ms`.
    fn new(sent: Instant, ttl_ms: u32) -> Self {
        let held = Self {
            lease: Lease::new(),
            started: sent,
            ttl_ms: AtomicU32::new(ttl_ms),
            connected: AtomicBool::new(true),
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
async fn listen(address: Box<str>, mut link: Link, routing: Arc<Routing>, held: Arc<Held>) {
    let mut asked = Instant::now();
    loop {
        serve(&mut link, asked, &routing, &held).await;
        held.connected.store(false, Ordering::Relaxed);
        (link, asked) = reconnect(&address, &routing).await;
        held.connected.store(true, Ordering::Relaxed);
    }
}

/// Reads from `link` and renews the lease until the connection fails. `asked` is
/// when the last request for a lease was sent.
async fn serve(link: &mut Link, mut asked: Instant, routing: &Routing, held: &Held) {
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
        _ => {}
    }
    Ok(())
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
