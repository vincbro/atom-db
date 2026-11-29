//! Range locks over real TCP: a real router asks real push clients to hold an area,
//! and the clients' writes wait, drain and land on the owner the unlock names.

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, sync::Arc, time::Duration};

    use atom_client::{Client, Mode, Policy};
    use atom_core::{
        Area, Cell, Database, DatabaseId, Range, Reason, Route, RouteHash, Schema, Version,
    };
    use atom_router::{Config, MemoryStore, MoveId, Router, Server};
    use tokio::{net::TcpListener, time};

    const CONFIG: Config = Config {
        ttl_ms: 5_000,
        margin_ms: 500,
    };
    /// In cell 0 and in cell 8 of the 16 cells `first_schema` has.
    const LOWER: RouteHash = RouteHash(0);
    const UPPER: RouteHash = RouteHash(1 << 63);
    const PAUSE: Duration = Duration::from_millis(150);
    const PATIENCE: Duration = Duration::from_secs(5);

    fn database(name: &str) -> Database {
        Database {
            name: name.into(),
            url: format!("postgres://{name}").into(),
        }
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
            Box::from([Some(database("a"))]),
        )
        .expect("one route over everything is valid")
    }

    /// The schema that moves the upper half, cells 8 to 15, to a new database.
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

    fn upper_half() -> Area {
        Area::Cells {
            first: Cell(8),
            last: Cell(15),
        }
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

    async fn connect(address: &str) -> Arc<Client> {
        let mode = Mode::Push {
            policy: Policy::Strict,
        };
        Arc::new(Client::connect(address, mode).await.unwrap())
    }

    /// Starts a move over the upper half and asks the clients to hold it.
    fn lock_upper(server: &Server<MemoryStore>, timeout_ms: u32) -> MoveId {
        let record = server.begin_move(upper_half(), Reason::Split).unwrap();
        server.lock(record.id, timeout_ms).unwrap();
        record.id
    }

    #[tokio::test]
    async fn a_write_in_flight_delays_the_confirmation() {
        let (server, address) = start().await;
        let client = connect(&address).await;
        let write = client.write(UPPER).await.unwrap();

        let id = lock_upper(&server, 5_000);
        assert!(
            time::timeout(PAUSE, server.wait_confirmed(id))
                .await
                .is_err(),
            "a write is in flight, so the client cannot confirm"
        );
        drop(write);
        time::timeout(PATIENCE, server.wait_confirmed(id))
            .await
            .expect("the client confirms once the write is done");
    }

    #[tokio::test]
    async fn a_write_that_waits_lands_on_the_new_owner() {
        let (server, address) = start().await;
        let client = connect(&address).await;
        let id = lock_upper(&server, 5_000);
        time::timeout(PATIENCE, server.wait_confirmed(id))
            .await
            .expect("with no write in flight the client confirms");

        let waiting = Arc::clone(&client);
        let write =
            tokio::spawn(async move { waiting.write(UPPER).await.map(|write| write.database()) });
        time::sleep(PAUSE).await;
        assert!(!write.is_finished(), "the write waits for the unlock");

        let sent = server.unlock(id, split(&server)).unwrap();
        time::timeout(PATIENCE, server.wait_until_acked(sent))
            .await
            .expect("the client acks the unlock");
        let database = time::timeout(PATIENCE, write)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            database,
            DatabaseId(1),
            "after the unlock, on the new owner"
        );
    }

    #[tokio::test]
    async fn the_rest_of_the_hash_space_and_reads_are_not_held() {
        let (server, address) = start().await;
        let client = connect(&address).await;
        let id = lock_upper(&server, 5_000);
        time::timeout(PATIENCE, server.wait_confirmed(id))
            .await
            .unwrap();

        let outside = time::timeout(PAUSE, client.write(LOWER)).await;
        assert!(outside.is_ok(), "a write outside the area goes on");
        let read = time::timeout(PAUSE, client.lookup(UPPER)).await;
        assert!(read.is_ok(), "a read inside the area goes on");
    }

    #[tokio::test]
    async fn a_lock_that_is_not_released_lapses_and_the_write_keeps_the_old_owner() {
        let (server, address) = start().await;
        let client = connect(&address).await;
        let id = lock_upper(&server, 200);
        time::timeout(PATIENCE, server.wait_confirmed(id))
            .await
            .unwrap();

        let write = time::timeout(PATIENCE, client.write(UPPER)).await;
        let database = write.expect("the lock times out").unwrap().database();
        assert_eq!(database, DatabaseId(0), "no unlock came, so nothing moved");
        assert!(!client.guard().is_held(UPPER), "the cell is free again");
    }
}
