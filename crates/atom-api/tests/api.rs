//! The API against a real PostgreSQL. The tests wipe it and share it, so they run one at a time:
//! `ATOM_TEST_DATABASE_URL=postgres://atom:atom@localhost:55432/atom cargo test -p atom-api -- --ignored --test-threads=1`.

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, env, sync::Arc, time::Duration};

    use atom_api::{CustomerId, PgData, Routed, Single, app, customer, schema, seed};
    use atom_client::{Client, Mode, Policy};
    use atom_core::{
        Area, Database, DatabaseId, Range, Reason, Route, RouteHash, RouteKey, Schema, Selector,
        Version,
    };
    use atom_router::{
        Config, Data, MemoryStore, Router, Server,
        mover::{Mover, Settings},
    };
    use sqlx::{PgPool, postgres::PgPoolOptions};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
        time,
    };

    const CONFIG: seed::Config = seed::Config {
        seed: 3,
        customers: 300,
        sessions_per_customer: 10,
        range: Range::ALL,
    };

    async fn seeded() -> (PgPool, String) {
        let url = env::var("ATOM_TEST_DATABASE_URL")
            .expect("ATOM_TEST_DATABASE_URL names a database that may be wiped");
        let pool = PgPoolOptions::new()
            .connect(&url)
            .await
            .expect("the database is up");
        seed::run(&pool, CONFIG).await.expect("seeding works");
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a free port");
        let address = listener.local_addr().expect("a bound address").to_string();
        let router = app::router(Arc::new(Single::new(pool.clone())));
        tokio::spawn(async move { axum::serve(listener, router).await });
        (pool, address)
    }

    /// One request, and the status line and body of the answer.
    async fn request(address: &str, method: &str, path: &str, body: &str) -> (u16, String) {
        let mut stream = TcpStream::connect(address).await.expect("the server is up");
        let message = format!(
            "{method} {path} HTTP/1.1\r\nHost: test\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(message.as_bytes()).await.expect("sent");
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.expect("read");
        let status = answer[9..12].parse().expect("a status code");
        let body = answer.split_once("\r\n\r\n").map_or("", |(_, body)| body);
        (status, body.to_owned())
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL, see the file comment"]
    async fn seeded_rows_carry_the_hash_of_their_customer() {
        let (pool, _) = seeded().await;
        let expected = customer::hash_column(CustomerId(42).route_hash());
        for (table, key) in [
            ("customers", "id"),
            ("vehicles", "customer_id"),
            ("parking_sessions", "customer_id"),
        ] {
            let wrong: i64 = sqlx::query_scalar(&format!(
                "SELECT count(*) FROM {table} WHERE {key} = 42 AND route_hash <> $1"
            ))
            .bind(expected)
            .fetch_one(&pool)
            .await
            .expect("counted");
            assert_eq!(
                wrong, 0,
                "every {table} row of customer 42 has the customer's hash"
            );
        }
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL, see the file comment"]
    async fn a_session_can_be_started_and_ended_once() {
        let (_, address) = seeded().await;
        let (status, body) = request(&address, "GET", "/customers/7/vehicles", "").await;
        assert_eq!(status, 200, "a seeded customer has vehicles");
        assert!(body.contains("plate"), "the vehicles are listed: {body}");

        let (status, body) = request(
            &address,
            "POST",
            "/customers/7/sessions",
            r#"{"vehicle_id":1}"#,
        )
        .await;
        assert_eq!(status, 200, "a session starts: {body}");
        let id: String = body.chars().filter(char::is_ascii_digit).collect();

        let path = format!("/customers/7/sessions/{id}/end");
        assert_eq!(
            request(&address, "POST", &path, "").await.0,
            200,
            "an open session ends"
        );
        assert_eq!(
            request(&address, "POST", &path, "").await.0,
            404,
            "an ended session does not end twice"
        );
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL, see the file comment"]
    async fn bad_requests_are_refused_with_a_status() {
        let (_, address) = seeded().await;
        assert_eq!(
            request(&address, "GET", "/customers/abc/vehicles", "")
                .await
                .0,
            400,
            "a customer id that is not a number"
        );
        assert_eq!(
            request(&address, "POST", "/customers/7/sessions/999999999/end", "")
                .await
                .0,
            404,
            "ending a session that does not exist"
        );
        assert_eq!(
            request(&address, "POST", "/customers/7/sessions", "")
                .await
                .0,
            400,
            "starting a session without a body"
        );
    }

    /// Starts a session for customer 7, which waits while the range is locked.
    async fn start_session(address: String) -> (u16, String) {
        let body = r#"{"vehicle_id":1}"#;
        request(&address, "POST", "/customers/7/sessions", body).await
    }

    /// A router over one database, the one the test wipes, and the server running on a port.
    async fn routed_router(url: &str) -> (Arc<Server<MemoryStore>>, String) {
        let schema = Schema::new(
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
                url: url.into(),
            })]),
        )
        .expect("one route over everything is valid");
        let config = Config {
            ttl_ms: 5_000,
            margin_ms: 500,
        };
        let router = Router::init(MemoryStore::new(), schema, config, 0).expect("a new store");
        let server = Arc::new(Server::new(router));
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a free port");
        let address = listener.local_addr().expect("a bound address").to_string();
        let running = Arc::clone(&server);
        tokio::spawn(async move { running.serve(listener).await });
        (server, address)
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL, see the file comment"]
    async fn a_write_waits_for_a_range_lock_and_a_read_does_not() {
        let (_, _) = seeded().await;
        let url = env::var("ATOM_TEST_DATABASE_URL").expect("the database url");
        let (server, router_address) = routed_router(&url).await;
        let client = Client::connect(
            &router_address,
            Mode::Push {
                policy: Policy::Strict,
            },
        )
        .await
        .expect("the client connects");
        let pools = Routed::connect(client, 4).await.expect("the pools open");
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a free port");
        let address = listener.local_addr().expect("a bound address").to_string();
        let api = app::router(Arc::new(pools));
        tokio::spawn(async move { axum::serve(listener, api).await });

        // lock the cell of customer 7
        let lock_bits = server.schema().lock_bits();
        let hash = CustomerId(7).route_hash();
        let cell = Area::of(
            Selector::Range(Range {
                first: hash,
                last: hash,
            }),
            lock_bits,
        )
        .expect("one hash is one cell");
        let record = server.begin_move(cell, Reason::Split).expect("a free area");
        server.lock(record.id, 5_000).expect("the lock is sent");
        server.wait_confirmed(record.id).await;

        let (status, _) = request(&address, "GET", "/customers/7/vehicles", "").await;
        assert_eq!(status, 200, "a read goes on during a lock");

        let write = tokio::spawn(start_session(address.clone()));
        time::sleep(Duration::from_millis(300)).await;
        assert!(
            !write.is_finished(),
            "the write waits while the range is locked"
        );

        let current = server.schema();
        let next = Version(current.version().0 + 1);
        let schema = current
            .add_database(
                Database {
                    name: "b".into(),
                    url: url.clone().into(),
                },
                next,
            )
            .0;
        let sent = server
            .unlock(record.id, schema)
            .expect("the unlock is sent");
        server.wait_until_acked(sent).await;
        let (status, body) = time::timeout(Duration::from_secs(5), write)
            .await
            .expect("the write finishes once the lock is gone")
            .expect("the request task ran");
        assert_eq!(status, 200, "the held write went through: {body}");
    }

    /// A second database next to the test one, created empty with the API's tables.
    async fn target_database(url: &str) -> (String, PgPool) {
        let (server, _) = url
            .rsplit_once('/')
            .expect("the url ends in a database name");
        let admin = PgPoolOptions::new().connect(url).await.expect("admin");
        sqlx::query("DROP DATABASE IF EXISTS atom_move_target")
            .execute(&admin)
            .await
            .expect("dropped");
        sqlx::query("CREATE DATABASE atom_move_target")
            .execute(&admin)
            .await
            .expect("created");
        let target_url = format!("{server}/atom_move_target");
        let pool = PgPoolOptions::new()
            .connect(&target_url)
            .await
            .expect("the target is up");
        schema::create(&pool).await.expect("tables");
        (target_url, pool)
    }

    /// Version 1: database 0 at `url` holds every hash, database 1 at `target_url` none.
    fn two_databases(url: &str, target_url: &str) -> Schema {
        let database = |name: &str, url: &str| {
            Some(Database {
                name: name.into(),
                url: url.into(),
            })
        };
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
            Box::from([database("a", url), database("b", target_url)]),
        )
        .expect("one route over everything is valid")
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL, see the file comment"]
    async fn copied_rows_can_be_deleted_from_the_target_again() {
        let (_, _) = seeded().await;
        let url = env::var("ATOM_TEST_DATABASE_URL").expect("the database url");
        let (target_url, _) = target_database(&url).await;
        let data = PgData::connect(&two_databases(&url, &target_url), 4)
            .await
            .expect("both pools open");
        let whole = Range {
            first: RouteHash(0),
            last: RouteHash(u64::MAX),
        };
        let rows = data.rows(DatabaseId(0), whole).await.expect("rows");

        data.copy(DatabaseId(0), DatabaseId(1), &rows)
            .await
            .expect("copied");
        let mut copied = data.rows(DatabaseId(1), whole).await.expect("rows");
        copied.sort_by_key(|row| (row.hash, row.key));
        let mut expected = rows.clone();
        expected.sort_by_key(|row| (row.hash, row.key));
        assert_eq!(
            copied, expected,
            "the target holds the same rows, digests too"
        );

        data.delete(DatabaseId(1), &rows).await.expect("deleted");
        assert!(
            data.rows(DatabaseId(1), whole)
                .await
                .expect("rows")
                .is_empty(),
            "nothing is left on the target"
        );
        assert_eq!(
            data.rows(DatabaseId(0), whole).await.expect("rows").len(),
            rows.len(),
            "the source is untouched"
        );
    }

    #[tokio::test]
    #[ignore = "needs PostgreSQL, see the file comment"]
    async fn a_range_moves_between_real_databases() {
        let (source_pool, _) = seeded().await;
        let url = env::var("ATOM_TEST_DATABASE_URL").expect("the database url");
        let (target_url, target_pool) = target_database(&url).await;
        let source = DatabaseId(0);
        let target = DatabaseId(1);
        let schema = two_databases(&url, &target_url);
        let data = PgData::connect(&schema, 4).await.expect("both pools open");
        let whole = Range {
            first: RouteHash(0),
            last: RouteHash(u64::MAX),
        };
        let upper = Range {
            first: RouteHash(1 << 63),
            last: RouteHash(u64::MAX),
        };
        let mut before = data.rows(source, whole).await.expect("rows");
        before.sort_by_key(|row| (row.hash, row.key));

        let config = Config {
            ttl_ms: 5_000,
            margin_ms: 500,
        };
        let router = Router::init(MemoryStore::new(), schema, config, 0).expect("a new store");
        let server = Server::new(router);
        let settings = Settings {
            lock_timeout_ms: 5_000,
            depth: 10,
            confirm_within: Duration::from_secs(5),
            ack_within: Duration::from_secs(5),
        };
        let report = Mover::new(&server, &data, settings)
            .split(upper, source, target)
            .await
            .expect("the move completes");

        assert!(report.copied > 0, "there were rows to move");
        assert!(
            data.rows(source, upper).await.expect("rows").is_empty(),
            "the source gave up the range"
        );
        let mut after = data.rows(source, whole).await.expect("rows");
        after.extend(data.rows(target, whole).await.expect("rows"));
        after.sort_by_key(|row| (row.hash, row.key));
        assert_eq!(after, before, "every row is on one database, unchanged");
        assert!(
            data.rows(target, whole)
                .await
                .expect("rows")
                .iter()
                .all(|row| upper.contains(row.hash)),
            "the target holds only the range"
        );
        let highest: Option<i64> = sqlx::query_scalar("SELECT max(id) FROM parking_sessions")
            .fetch_one(&target_pool)
            .await
            .expect("max");
        let next: i64 = sqlx::query_scalar("SELECT nextval('parking_session_ids')")
            .fetch_one(&target_pool)
            .await
            .expect("next");
        assert!(
            next > highest.expect("sessions moved"),
            "new sessions on the target cannot reuse a moved id"
        );
        drop(source_pool);
    }
}
