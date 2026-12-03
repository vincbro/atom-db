//! A real router and real clients over TCP, in push and in pull mode.

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, num::NonZeroUsize, sync::Arc, time::Duration};

    use atom_client::{Client, Mode, Policy};
    use atom_core::{Database, DatabaseId, Range, Route, RouteHash, Schema, Version};
    use atom_router::{Config, MemoryStore, Router, Server};
    use tokio::{net::TcpListener, time};

    const CONFIG: Config = Config {
        ttl_ms: 5_000,
        margin_ms: 500,
    };
    const UPPER: RouteHash = RouteHash(1 << 63);

    fn database(name: &str) -> Database {
        Database {
            name: name.into(),
            url: format!("postgres://{name}").into(),
        }
    }

    /// Version 1: database `a` holds the whole hash space.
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
            Box::from([Some(database("a"))]),
        )
        .expect("one route over everything is valid")
    }

    /// The next version: a second database `b` that holds the upper half.
    fn split(server: &Server<MemoryStore>) -> Schema {
        let current = server.schema();
        let next = Version(current.version().0 + 1);
        let (with_second, second) = current.add_database(database("b"), next);
        with_second
            .assign(
                Range {
                    first: UPPER,
                    last: RouteHash(u64::MAX),
                },
                second,
                next,
            )
            .expect("an upper half is a range")
    }

    async fn start() -> (Arc<Server<MemoryStore>>, String) {
        let router = Router::init(MemoryStore::new(), first_schema(), CONFIG, 0).unwrap();
        let server = Arc::new(Server::new(router));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let running = Arc::clone(&server);
        tokio::spawn(async move { running.serve(listener).await });
        (server, address)
    }

    /// Waits until `count` push clients are registered with the server.
    async fn registered(server: &Server<MemoryStore>, count: usize) {
        let registered = async {
            while server.pushed_clients() != count {
                time::sleep(Duration::from_millis(1)).await;
            }
        };
        time::timeout(Duration::from_secs(5), registered)
            .await
            .expect("the clients register, or the server notices they are gone");
    }

    fn pull(connections: usize) -> Mode {
        Mode::Pull {
            connections: NonZeroUsize::new(connections).expect("at least one"),
        }
    }

    #[tokio::test]
    async fn a_push_client_gets_the_new_schema_without_asking() {
        let (server, address) = start().await;
        let client = Client::connect(
            &address,
            Mode::Push {
                policy: Policy::Strict,
            },
        )
        .await
        .unwrap();
        assert_eq!(
            client.lookup(UPPER).await.unwrap(),
            DatabaseId(0),
            "before the split"
        );

        let sent = server.install(split(&server)).unwrap();
        let took = time::timeout(Duration::from_secs(5), server.wait_until_acked(sent))
            .await
            .expect("the client acks");

        assert_eq!(
            client.routing().version(),
            Version(2),
            "installed by the push alone"
        );
        assert_eq!(
            client.lookup(UPPER).await.unwrap(),
            DatabaseId(1),
            "the upper half moved"
        );
        assert_eq!(
            client.lookup(RouteHash(0)).await.unwrap(),
            DatabaseId(0),
            "the lower half stayed"
        );
        assert!(took < Duration::from_secs(5), "propagation was measured");
    }

    #[tokio::test]
    async fn a_pull_client_learns_of_a_change_on_its_next_lookup() {
        let (server, address) = start().await;
        let client = Client::connect(&address, pull(2)).await.unwrap();
        assert_eq!(
            client.lookup(UPPER).await.unwrap(),
            DatabaseId(0),
            "before the split"
        );
        assert_eq!(
            server.pushed_clients(),
            0,
            "a pull client is never pushed to"
        );

        server.install(split(&server)).unwrap();
        assert_eq!(
            client.routing().version(),
            Version(1),
            "nothing is pushed to it"
        );
        assert_eq!(
            client.lookup(UPPER).await.unwrap(),
            DatabaseId(1),
            "the check fetched the schema"
        );
        assert_eq!(client.routing().version(), Version(2), "and installed it");
    }

    #[tokio::test]
    async fn a_pull_client_that_is_current_is_answered_without_a_schema() {
        let (_server, address) = start().await;
        let client = Client::connect(&address, pull(1)).await.unwrap();
        for _ in 0..100 {
            client.lookup(UPPER).await.unwrap();
        }
        assert_eq!(client.routing().version(), Version(1), "still version 1");
    }

    #[tokio::test]
    async fn every_push_client_acks_one_change() {
        let (server, address) = start().await;
        let mut clients = Vec::new();
        for _ in 0..16 {
            clients.push(
                Client::connect(
                    &address,
                    Mode::Push {
                        policy: Policy::Strict,
                    },
                )
                .await
                .unwrap(),
            );
        }
        registered(&server, 16).await;

        let sent = server.install(split(&server)).unwrap();
        time::timeout(Duration::from_secs(5), server.wait_until_acked(sent))
            .await
            .expect("all 16 ack");
        for client in &clients {
            assert_eq!(
                client.routing().version(),
                Version(2),
                "every client has the new schema"
            );
        }
    }

    #[tokio::test]
    async fn a_client_that_goes_away_is_no_longer_pushed_to() {
        let (server, address) = start().await;
        let client = Client::connect(
            &address,
            Mode::Push {
                policy: Policy::Strict,
            },
        )
        .await
        .unwrap();
        assert_eq!(server.pushed_clients(), 1, "registered");
        drop(client);
        registered(&server, 0).await;

        let sent = server.install(split(&server)).unwrap();
        assert!(
            time::timeout(Duration::from_millis(100), server.wait_until_acked(sent))
                .await
                .is_err(),
            "its lease still runs, so it is waited for"
        );
        time::timeout(Duration::from_secs(15), server.wait_until_acked(sent))
            .await
            .expect("and once the lease has ended, no longer");
    }
}
