//! Random connects, drops, installs and moves against a real server, over TCP.
//!
//! The clients are light fakes that speak the frames and nothing else: a push client
//! says `Hello` and acks every schema it is sent, and a pull client asks with a
//! `Check`. After every step the server must agree with a model that only counts: who
//! is registered for pushes, which version the router is at, and that every push
//! client holds it once its ack is in. The server checks its own invariants on every call.
//!
//! Each case starts a server and opens sockets, so it takes a fraction of the cases
//! the other fuzz tests run.

use std::{
    result,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use atom_core::{Area, Cell, Database, Message, Reason, Version};
use proptest::{collection, prelude::*, test_runner::TestCaseError};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    runtime::Builder,
    task::JoinHandle,
    time,
};

use super::*;
use crate::{
    router::{Config, tests::first_schema},
    store::MemoryStore,
};

type Outcome = result::Result<(), TestCaseError>;

const CASES: u32 = 24;
const PATIENCE: Duration = Duration::from_secs(5);

#[derive(Clone, Debug)]
enum Operation {
    ConnectPush,
    ConnectPull,
    DropPush { index: usize },
    DropPull { index: usize },
    Install,
    Move,
}

fn operation() -> impl Strategy<Value = Operation> {
    prop_oneof![
        3 => Just(Operation::ConnectPush),
        2 => Just(Operation::ConnectPull),
        2 => any::<usize>().prop_map(|index| Operation::DropPush { index }),
        1 => any::<usize>().prop_map(|index| Operation::DropPull { index }),
        3 => Just(Operation::Install),
        2 => Just(Operation::Move),
    ]
}

/// A push client that acks everything. Dropping it closes its connection.
struct PushClient {
    task: JoinHandle<()>,
    version: Arc<AtomicU64>,
    /// How many locks it has been asked to hold, and has confirmed.
    locks: Arc<AtomicU64>,
}

impl Drop for PushClient {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn send(stream: &mut TcpStream, message: &Message) {
    let mut frame = Vec::new();
    message.extend_frame(&mut frame).expect("a small message");
    stream.write_all(&frame).await.expect("the server is up");
}

async fn receive(stream: &mut TcpStream, buffer: &mut Vec<u8>) -> Option<Message> {
    loop {
        if let Ok(Some((message, used))) = Message::decode(buffer) {
            buffer.drain(..used);
            return Some(message);
        }
        if stream.read_buf(buffer).await.ok()? == 0 {
            return None;
        }
    }
}

/// What a push client does: ack every schema, confirm every lock, ack every unlock.
async fn behave(mut stream: TcpStream, seen: Arc<AtomicU64>, locks: Arc<AtomicU64>) {
    let mut buffer = Vec::new();
    while let Some(message) = receive(&mut stream, &mut buffer).await {
        let reply = match message {
            Message::Schema { schema, .. } | Message::Unlock { schema, .. } => {
                seen.store(schema.version().0, Ordering::SeqCst);
                Message::Ack {
                    version: schema.version(),
                }
            }
            Message::Lock { lock, .. } => {
                locks.fetch_add(1, Ordering::SeqCst);
                Message::LockConfirm { id: lock.id }
            }
            _ => continue,
        };
        send(&mut stream, &reply).await;
    }
}

async fn connect_push(address: &str) -> PushClient {
    let mut stream = TcpStream::connect(address).await.expect("the server is up");
    send(
        &mut stream,
        &Message::Hello {
            version: Version(0),
        },
    )
    .await;
    let version = Arc::new(AtomicU64::new(0));
    let locks = Arc::new(AtomicU64::new(0));
    let task = tokio::spawn(behave(stream, Arc::clone(&version), Arc::clone(&locks)));
    PushClient {
        task,
        version,
        locks,
    }
}

struct Harness {
    server: Arc<Server<MemoryStore>>,
    address: String,
    pushers: Vec<PushClient>,
    pullers: Vec<TcpStream>,
    version: u64,
}

impl Harness {
    async fn run(&mut self, operation: &Operation) -> Outcome {
        match *operation {
            Operation::ConnectPush => {
                self.pushers.push(connect_push(&self.address).await);
                self.until_current().await?;
            }
            Operation::ConnectPull => self.connect_pull().await?,
            Operation::DropPush { index } => {
                if !self.pushers.is_empty() {
                    let at = index % self.pushers.len();
                    drop(self.pushers.swap_remove(at));
                }
            }
            Operation::DropPull { index } => {
                if !self.pullers.is_empty() {
                    let at = index % self.pullers.len();
                    drop(self.pullers.swap_remove(at));
                }
            }
            Operation::Install => self.install().await?,
            Operation::Move => self.relocate().await?,
        }
        self.agree().await
    }

    async fn connect_pull(&mut self) -> Outcome {
        let mut stream = TcpStream::connect(&self.address)
            .await
            .expect("the server is up");
        send(
            &mut stream,
            &Message::Check {
                version: Version(0),
            },
        )
        .await;
        let mut buffer = Vec::new();
        let reply = receive(&mut stream, &mut buffer).await;
        prop_assert!(
            matches!(reply, Some(Message::Schema { .. })),
            "a check from version 0 is behind"
        );
        self.pullers.push(stream);
        Ok(())
    }

    async fn install(&mut self) -> Outcome {
        let current = self.server.schema();
        let next = Version(current.version().0 + 1);
        let database = Database {
            name: "db".into(),
            url: "postgres://db".into(),
        };
        let sent = self
            .server
            .install(current.add_database(database, next).0)
            .expect("a newer version installs");
        self.version += 1;
        prop_assert!(
            time::timeout(PATIENCE, self.server.wait_until_acked(sent))
                .await
                .is_ok(),
            "every registered client acks"
        );
        self.until_current().await
    }

    /// A whole move: every push client is asked to hold the area exactly once and
    /// confirms, and the unlock brings the new version to all of them.
    async fn relocate(&mut self) -> Outcome {
        let before: Vec<u64> = self
            .pushers
            .iter()
            .map(|client| client.locks.load(Ordering::SeqCst))
            .collect();
        let record = self
            .server
            .begin_move(Area::Cell(Cell(0)), Reason::Move)
            .expect("nothing else holds the area");
        self.server
            .lock(record.id, 1_000)
            .expect("a move that is copying locks");
        prop_assert!(
            time::timeout(PATIENCE, self.server.wait_confirmed(record.id))
                .await
                .is_ok(),
            "every registered client confirms the lock"
        );
        for (client, was) in self.pushers.iter().zip(before) {
            prop_assert_eq!(
                client.locks.load(Ordering::SeqCst),
                was + 1,
                "a client is asked to hold the area once"
            );
        }
        let current = self.server.schema();
        let next = Version(current.version().0 + 1);
        let database = Database {
            name: "db".into(),
            url: "postgres://db".into(),
        };
        let sent = self
            .server
            .unlock(record.id, current.add_database(database, next).0)
            .expect("a locked move unlocks");
        self.version += 1;
        prop_assert!(
            time::timeout(PATIENCE, self.server.wait_until_acked(sent))
                .await
                .is_ok(),
            "every registered client acks the unlock"
        );
        self.server
            .advance_move(record.id, MoveStep::Done)
            .expect("an unlocked move is done");
        self.until_current().await
    }

    /// Waits until every push client the model holds has the model's version.
    async fn until_current(&self) -> Outcome {
        let current = async {
            while self
                .pushers
                .iter()
                .any(|client| client.version.load(Ordering::SeqCst) != self.version)
            {
                time::sleep(Duration::from_millis(1)).await;
            }
        };
        prop_assert!(
            time::timeout(PATIENCE, current).await.is_ok(),
            "every push client holds version {}",
            self.version
        );
        Ok(())
    }

    /// The server's registry settles on the model's: a dropped connection is noticed, a pull client is never in it.
    async fn agree(&self) -> Outcome {
        let settled = async {
            while self.server.pushed_clients() != self.pushers.len() {
                time::sleep(Duration::from_millis(1)).await;
            }
        };
        prop_assert!(
            time::timeout(PATIENCE, settled).await.is_ok(),
            "{} push clients are registered, not {}",
            self.pushers.len(),
            self.server.pushed_clients()
        );
        prop_assert_eq!(
            self.server.version().0,
            self.version,
            "the router's version"
        );
        Ok(())
    }
}

async fn start() -> (Arc<Server<MemoryStore>>, String) {
    let config = Config {
        ttl_ms: 1_000,
        margin_ms: 100,
    };
    let router =
        Router::init(MemoryStore::new(), first_schema(), config, 0).expect("an empty store starts");
    let server = Arc::new(Server::new(router));
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("a free port");
    let address = listener.local_addr().expect("a bound address").to_string();
    let running = Arc::clone(&server);
    tokio::spawn(async move { running.serve(listener).await });
    (server, address)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(CASES))]

    #[test]
    fn the_server_matches_the_model(operations in collection::vec(operation(), 1..14)) {
        let runtime = Builder::new_current_thread().enable_all().build().expect("a runtime starts");
        runtime.block_on(async {
            let (server, address) = start().await;
            let mut harness = Harness {
                server,
                address,
                pushers: Vec::new(),
                pullers: Vec::new(),
                version: 1,
            };
            for operation in &operations {
                harness.run(operation).await?;
            }
            Ok::<(), TestCaseError>(())
        })?;
    }
}
