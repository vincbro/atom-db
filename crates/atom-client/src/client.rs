use std::{
    num::NonZeroUsize,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use atom_core::{DatabaseId, Message, RouteHash, Version};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::Mutex,
    task::JoinHandle,
};

use crate::routing::Routing;

mod error;
pub use error::{Error, Result};

/// How a client learns about a new schema. It is the only difference between the
/// two systems: the router, the messages, the installer and the lookup are shared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// One connection the router writes every new schema to. A lookup never
    /// leaves the process.
    Push,
    /// A version check against the router before every lookup, over a pool of
    /// connections. The router answers with the schema only if the client is behind.
    Pull { connections: NonZeroUsize },
}

/// A connection to the router and the routing schema it keeps current.
///
/// A push client holds a task that reads the schemas the router sends, installs
/// each and acks it. A pull client holds a pool of connections, and `lookup` asks
/// the router whether its version is current first.
///
/// Invariants, which hold after every call and which a debug build checks:
/// - `routing` is the one schema every lookup answers from and the only one the
///   connection installs into, so the version a lookup sees never goes down.
/// - A push client has one connection, read by one task that ends with the
///   client, and a pull client has at least one connection.
#[derive(Debug)]
pub struct Client {
    routing: Arc<Routing>,
    updates: Updates,
}

#[derive(Debug)]
enum Updates {
    Push {
        task: JoinHandle<()>,
        connected: Arc<AtomicBool>,
    },
    Pull {
        links: Box<[Mutex<Link>]>,
        next: AtomicUsize,
    },
}

impl Client {
    /// Connects to the router at `address` and fetches the schema it holds. A
    /// push client says `Hello` and is pushed every later schema. A pull client
    /// asks with a `Check` and is not registered.
    pub async fn connect(address: &str, mode: Mode) -> Result<Self> {
        match mode {
            Mode::Push => Self::connect_push(address).await,
            Mode::Pull { connections } => Self::connect_pull(address, connections).await,
        }
    }

    async fn connect_push(address: &str) -> Result<Self> {
        let mut link = Link::connect(address).await?;
        let hello = Message::Hello {
            version: Version(0),
        };
        let Message::Schema { schema, .. } = link.ask(&hello).await? else {
            return Err(Error::Unexpected);
        };
        let routing = Arc::new(Routing::new(schema));
        link.send(&Message::Ack {
            version: routing.version(),
        })
        .await?;
        let connected = Arc::new(AtomicBool::new(true));
        let task = tokio::spawn(listen(link, Arc::clone(&routing), Arc::clone(&connected)));
        let client = Self {
            routing,
            updates: Updates::Push { task, connected },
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
            },
        };
        client.check_invariants();
        Ok(client)
    }

    /// The database a customer with this hash lives on. A push client answers
    /// from its local schema. A pull client asks the router first, and installs
    /// the schema it gets back if it was behind.
    pub async fn lookup(&self, hash: RouteHash) -> Result<DatabaseId> {
        if let Updates::Pull { links, next } = &self.updates {
            self.refresh(links, next).await?;
        }
        Ok(self.routing.lookup(hash))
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
            Updates::Push { connected, .. } => connected.load(Ordering::Relaxed),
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

    async fn refresh(&self, links: &[Mutex<Link>], next: &AtomicUsize) -> Result<()> {
        let turn = next.fetch_add(1, Ordering::Relaxed) % links.len().max(1);
        let link = links.get(turn).ok_or(Error::NoConnections)?;
        let check = Message::Check {
            version: self.routing.version(),
        };
        match link.lock().await.ask(&check).await? {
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

/// What a push client does for as long as it is connected: install every schema the
/// router sends, and ack the version it now has.
async fn listen(mut link: Link, routing: Arc<Routing>, connected: Arc<AtomicBool>) {
    while let Ok(message) = link.receive().await {
        let Message::Schema { schema, .. } = message else {
            continue;
        };
        if let Ok(version) = routing.install(schema)
            && link.send(&Message::Ack { version }).await.is_err()
        {
            break;
        }
    }
    connected.store(false, Ordering::Relaxed);
}
