//! Random connects, drops, installs and lookups with real push and pull clients and a
//! real router over TCP, against a model that only counts versions.
//!
//! The rules it holds the system to: a push client has the new version once the router
//! has seen its ack, a pull client has it after its next lookup, and no client ever
//! holds a version above the router's or one that is lower than it held before.
//!
//! Each case starts a server and opens sockets, so it takes a fraction of the cases the
//! other fuzz tests run.

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, num::NonZeroUsize, sync::Arc, time::Duration};

    use atom_client::{Client, Mode, Policy};
    use atom_core::{Database, DatabaseId, Range, Route, RouteHash, Schema, Version};
    use atom_router::{Config, MemoryStore, Router, Server};
    use proptest::{collection, prelude::*, test_runner::TestCaseError};
    use tokio::{net::TcpListener, runtime::Builder, time};

    type Outcome = Result<(), TestCaseError>;

    const CASES: u32 = 16;
    const PATIENCE: Duration = Duration::from_secs(5);

    #[derive(Clone, Debug)]
    enum Operation {
        ConnectPush,
        ConnectPull,
        Drop { index: usize },
        Install,
        LookupAll,
    }

    fn operation() -> impl Strategy<Value = Operation> {
        prop_oneof![
            3 => Just(Operation::ConnectPush),
            3 => Just(Operation::ConnectPull),
            2 => any::<usize>().prop_map(|index| Operation::Drop { index }),
            3 => Just(Operation::Install),
            3 => Just(Operation::LookupAll),
        ]
    }

    fn first_schema() -> Schema {
        Schema::new(
            Version(1),
            4,
            Box::from([Route {
                range: Range {
                    first: RouteHash(0),
                    last: RouteHash(u64::MAX),
                },
                database: DatabaseId(0),
            }]),
            HashMap::new(),
            Box::from([Some(Database {
                name: "a".into(),
                url: "postgres://a".into(),
            })]),
        )
        .expect("one route over everything is valid")
    }

    /// A client and the highest version it has ever held.
    struct Tracked {
        client: Client,
        highest: u64,
        push: bool,
    }

    struct Harness {
        server: Arc<Server<MemoryStore>>,
        address: String,
        clients: Vec<Tracked>,
        version: u64,
    }

    /// Waits until every push client has the router's version, which also covers a connection
    /// that was dropped while the schema was on its way.
    async fn wait_pushed(clients: &[Tracked], version: u64) {
        while !clients
            .iter()
            .all(|tracked| !tracked.push || tracked.client.routing().version().0 == version)
        {
            time::sleep(Duration::from_millis(1)).await;
        }
    }

    impl Harness {
        async fn run(&mut self, operation: &Operation) -> Outcome {
            match *operation {
                Operation::ConnectPush => {
                    self.connect(Mode::Push {
                        policy: Policy::Strict,
                    })
                    .await?;
                }
                Operation::ConnectPull => {
                    let one = NonZeroUsize::MIN;
                    self.connect(Mode::Pull { connections: one }).await?;
                }
                Operation::Drop { index } => self.drop_client(index),
                Operation::Install => self.install().await?,
                Operation::LookupAll => self.lookup_all().await?,
            }
            self.check()
        }

        fn drop_client(&mut self, index: usize) {
            if self.clients.is_empty() {
                return;
            }
            let at = index % self.clients.len();
            drop(self.clients.swap_remove(at));
        }

        async fn connect(&mut self, mode: Mode) -> Outcome {
            let client = Client::connect(&self.address, mode)
                .await
                .map_err(|error| TestCaseError::fail(format!("a client connects: {error}")))?;
            // a client that connects is current, whichever way it asks
            prop_assert_eq!(
                client.routing().version().0,
                self.version,
                "a new client is current"
            );
            self.clients.push(Tracked {
                client,
                highest: self.version,
                push: matches!(mode, Mode::Push { .. }),
            });
            Ok(())
        }

        async fn install(&mut self) -> Outcome {
            let current = self.server.schema();
            let next = Version(current.version().0 + 1);
            let database = Database {
                name: "db".into(),
                url: "postgres://db".into(),
            };
            let schema = current.add_database(database, next).0;
            let sent = self
                .server
                .install(schema)
                .expect("a newer version installs");
            self.version += 1;
            prop_assert!(
                time::timeout(PATIENCE, self.server.wait_until_acked(sent))
                    .await
                    .is_ok(),
                "every registered client acks"
            );
            self.until_pushed().await
        }

        async fn until_pushed(&self) -> Outcome {
            let pushed = wait_pushed(&self.clients, self.version);
            prop_assert!(
                time::timeout(PATIENCE, pushed).await.is_ok(),
                "push clients hold the new version"
            );
            Ok(())
        }

        async fn lookup_all(&self) -> Outcome {
            for tracked in &self.clients {
                self.lookup(tracked).await?;
            }
            Ok(())
        }

        /// One lookup: a pull client asks the router and so must be current after it.
        async fn lookup(&self, tracked: &Tracked) -> Outcome {
            tracked
                .client
                .lookup(RouteHash(0))
                .await
                .map_err(|error| TestCaseError::fail(format!("a lookup works: {error}")))?;
            let held = tracked.client.routing().version().0;
            prop_assert!(
                tracked.push || held == self.version,
                "a pull client is current after a lookup"
            );
            Ok(())
        }

        fn check(&mut self) -> Outcome {
            for tracked in &mut self.clients {
                let held = tracked.client.routing().version().0;
                prop_assert!(held <= self.version, "no client is ahead of the router");
                prop_assert!(
                    held >= tracked.highest,
                    "a client's version never goes down"
                );
                tracked.highest = held;
            }
            Ok(())
        }
    }

    async fn start() -> (Arc<Server<MemoryStore>>, String) {
        // short, since the router waits out the lease of a client that was dropped
        let config = Config {
            ttl_ms: 1_000,
            margin_ms: 100,
        };
        let router = Router::init(MemoryStore::new(), first_schema(), config, 0)
            .expect("an empty store starts");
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
        fn clients_and_router_agree(operations in collection::vec(operation(), 1..14)) {
            let runtime = Builder::new_current_thread().enable_all().build().expect("a runtime starts");
            runtime.block_on(async {
                let (server, address) = start().await;
                let mut harness = Harness { server, address, clients: Vec::new(), version: 1 };
                for operation in &operations {
                    harness.run(operation).await?;
                }
                Ok::<(), TestCaseError>(())
            })?;
        }
    }
}
