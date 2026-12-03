//! Leases over real TCP: a push client renews its lease while the router answers, a
//! strict one stops serving when the router is gone and a soft one does not, and
//! both come back by themselves when the router does.

#[cfg(test)]
mod tests {
    use std::{
        collections::HashMap,
        net::SocketAddr,
        num::NonZeroUsize,
        sync::{Arc, mpsc},
        time::Duration,
    };

    use atom_client::{Client, Mode, Policy, client::Error};
    use atom_core::{
        Area, Database, DatabaseId, Range, Reason, Route, RouteHash, Schema, Selector, Version,
    };
    use atom_router::{Config, MemoryStore, Router, Server};
    use tokio::{net::TcpSocket, runtime::Runtime, time};

    const TTL: Duration = Duration::from_millis(300);
    const CONFIG: Config = Config {
        ttl_ms: 300,
        margin_ms: 50,
    };
    const PROBE: RouteHash = RouteHash(5);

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

    /// A router on its own runtime, so that dropping the runtime is the router dying:
    /// its connections close with it. `address` is where it listens, or any port.
    /// `version` is the version it starts at, which a restarted router can have moved on.
    fn router(address: &str, version: u64) -> (Runtime, String) {
        let (runtime, address, _) = served(address, version);
        (runtime, address)
    }

    /// A [`router`] and the server it runs, to start a move on.
    fn served(address: &str, version: u64) -> (Runtime, String, Arc<Server<MemoryStore>>) {
        let runtime = Runtime::new().expect("a runtime starts");
        let router = Router::init(MemoryStore::new(), first_schema(), CONFIG, 0)
            .expect("an empty store starts");
        let server = Arc::new(Server::new(router));
        for next in 2..=version {
            let schema = server
                .schema()
                .add_database(
                    Database {
                        name: format!("db{next}").into(),
                        url: "postgres://db".into(),
                    },
                    Version(next),
                )
                .0;
            server.install(schema).expect("a newer version installs");
        }
        let (bound, listening) = mpsc::channel();
        let address: SocketAddr = address.parse().expect("an address");
        let serving = Arc::clone(&server);
        runtime.spawn(async move {
            // the address may still be in TIME_WAIT from the router that died
            let socket = TcpSocket::new_v4().expect("a socket");
            socket.set_reuseaddr(true).expect("reuse the address");
            socket.bind(address).expect("the port is free");
            let listener = socket.listen(16).expect("listening");
            bound
                .send(listener.local_addr().expect("a bound address").to_string())
                .expect("the test is waiting");
            serving.serve(listener).await
        });
        let address = listening.recv().expect("the router listens");
        (runtime, address, server)
    }

    fn everything() -> Range {
        Range {
            first: RouteHash(0),
            last: RouteHash(u64::MAX),
        }
    }

    /// Waits until the client holds `version` and a lease.
    async fn caught_up(client: &Client, version: Version) {
        while !client.is_leased() || client.routing().version() != version {
            time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Waits until a lookup on `client` works.
    async fn answers(client: &Client) {
        while client.lookup(PROBE).await.is_err() {
            time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn kill(runtime: Runtime) {
        runtime.shutdown_background();
    }

    #[tokio::test]
    async fn renewals_keep_a_lease_running() {
        let (runtime, address) = router("127.0.0.1:0", 1);
        let client = Client::connect(
            &address,
            Mode::Push {
                policy: Policy::Strict,
            },
        )
        .await
        .unwrap();
        time::sleep(TTL * 4).await;
        assert!(
            client.is_leased(),
            "the lease was renewed past its first ttl"
        );
        assert!(client.lookup(PROBE).await.is_ok(), "so it still serves");
        kill(runtime);
    }

    #[tokio::test]
    async fn a_strict_client_stops_when_the_router_is_gone_and_a_soft_one_does_not() {
        let (runtime, address) = router("127.0.0.1:0", 1);
        let strict = Client::connect(
            &address,
            Mode::Push {
                policy: Policy::Strict,
            },
        )
        .await
        .unwrap();
        let soft = Client::connect(
            &address,
            Mode::Push {
                policy: Policy::Soft,
            },
        )
        .await
        .unwrap();
        kill(runtime);
        time::sleep(TTL * 2).await;

        assert!(!strict.is_leased(), "the lease ran out");
        assert!(
            matches!(strict.lookup(PROBE).await, Err(Error::LeaseExpired)),
            "a strict client refuses"
        );
        assert_eq!(
            soft.lookup(PROBE).await.unwrap(),
            DatabaseId(0),
            "a soft client serves what it holds"
        );
        assert!(
            matches!(soft.write(PROBE).await, Err(Error::LeaseExpired)),
            "but a write needs a lease"
        );
        assert!(!soft.is_connected(), "and it is looking for the router");
    }

    #[tokio::test]
    async fn a_write_whose_lease_runs_out_at_a_lock_is_refused() {
        let (runtime, address, server) = served("127.0.0.1:0", 1);
        let mode = Mode::Push {
            policy: Policy::Soft,
        };
        let client = Arc::new(Client::connect(&address, mode).await.unwrap());
        let area = Area::of(Selector::Range(everything()), 4).expect("the whole grid");
        let record = server.begin_move(area, Reason::Move).unwrap();
        // the lock outlasts the lease, so the write is still waiting when the lease ends
        server.lock(record.id, 1_000).unwrap();
        server.wait_confirmed(record.id).await;
        let waiting = Arc::clone(&client);
        let write = tokio::spawn(async move { waiting.write(PROBE).await.map(|_| ()) });
        time::sleep(TTL / 3).await;
        assert!(!write.is_finished(), "it waits at the lock");
        kill(runtime);

        let result = write.await.unwrap();
        assert!(
            matches!(result, Err(Error::LeaseExpired)),
            "the lock lapsed, and so had the lease, got {result:?}"
        );
    }

    #[tokio::test]
    async fn a_pull_client_fails_while_the_router_is_gone_and_recovers_when_it_returns() {
        let (runtime, address) = router("127.0.0.1:0", 1);
        let one = NonZeroUsize::MIN;
        let pull = Client::connect(&address, Mode::Pull { connections: one })
            .await
            .unwrap();
        assert!(
            pull.lookup(PROBE).await.is_ok(),
            "it works while the router is up"
        );
        kill(runtime);
        assert!(
            pull.lookup(PROBE).await.is_err(),
            "it cannot check without the router"
        );

        let (runtime, _) = router(&address, 2);
        time::timeout(Duration::from_secs(5), answers(&pull))
            .await
            .expect("it reconnects by itself");
        assert_eq!(
            pull.routing().version(),
            Version(2),
            "and learns what it missed"
        );
        kill(runtime);
    }

    #[tokio::test]
    async fn clients_come_back_with_their_version_when_the_router_does() {
        let (runtime, address) = router("127.0.0.1:0", 1);
        let strict = Client::connect(
            &address,
            Mode::Push {
                policy: Policy::Strict,
            },
        )
        .await
        .unwrap();
        kill(runtime);
        time::sleep(TTL * 2).await;
        assert!(strict.lookup(PROBE).await.is_err(), "it is cut off");

        // the router returns at the same address, having moved on to version 3
        let (runtime, _) = router(&address, 3);
        time::timeout(Duration::from_secs(5), caught_up(&strict, Version(3)))
            .await
            .expect("it reconnects, gets the schema it was behind on and its lease");
        assert!(strict.lookup(PROBE).await.is_ok(), "and serves again");
        kill(runtime);
    }
}
