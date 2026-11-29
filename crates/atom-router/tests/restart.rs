//! The router as a user runs it: on a file, restarted, and on a damaged file.

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, env, fs, path::PathBuf, process};

    use atom_core::{
        Area, Cell, Database, DatabaseId, Message, Range, Reason, Route, RouteHash, Schema, Version,
    };
    use atom_router::{AuditEvent, ClientId, Config, MoveStep, Router, SqliteStore};

    const CONFIG: Config = Config {
        ttl_ms: 5_000,
        margin_ms: 500,
    };

    /// A database file that is removed with its journal when the test ends.
    struct TempFile(PathBuf);

    impl TempFile {
        fn new(name: &str) -> Self {
            Self(env::temp_dir().join(format!("atom-router-{name}-{}.db", process::id())))
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            for suffix in ["", "-wal", "-shm"] {
                let mut path = self.0.clone().into_os_string();
                path.push(suffix);
                drop(fs::remove_file(path));
            }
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
            Box::from([Some(Database {
                name: "a".into(),
                url: "postgres://a".into(),
            })]),
        )
        .expect("one route over everything is valid")
    }

    fn open(file: &TempFile) -> SqliteStore {
        SqliteStore::open(&file.0).expect("the file opens")
    }

    #[test]
    fn a_restarted_router_keeps_its_versions_and_its_log_and_drops_its_clients() {
        let file = TempFile::new("restart");
        let mut router = Router::init(open(&file), first_schema(), CONFIG, 0).unwrap();
        router.hello(ClientId(1), Version(1), 1).unwrap();
        let second = router
            .schema()
            .add_database(
                Database {
                    name: "b".into(),
                    url: "postgres://b".into(),
                },
                router.next_version(),
            )
            .0;
        router.install(second, 2).unwrap();
        router.ack(ClientId(1), Version(2), 3).unwrap();
        let area = Area::Cells {
            first: Cell(0),
            last: Cell(7),
        };
        let record = router.begin_move(area, Reason::Split, 4).unwrap();
        drop(router.into_store().unwrap());

        let mut restarted = Router::open(open(&file), CONFIG, 5).unwrap();
        assert_eq!(
            restarted.schema().version(),
            Version(2),
            "the newest version"
        );
        assert_eq!(
            restarted.lease_end_ms(ClientId(1)),
            None,
            "a client must say hello again"
        );
        let moves: Vec<_> = restarted.moves().map(|held| (held.id, held.step)).collect();
        assert_eq!(
            moves,
            [(record.id, MoveStep::Aborted)],
            "a move that never unlocked is given up"
        );
        let acks = restarted
            .audit()
            .unwrap()
            .into_iter()
            .filter(|entry| matches!(entry.event, AuditEvent::Ack { .. }))
            .count();
        assert_eq!(
            acks, 1,
            "the ack that was waiting in memory reached the file"
        );
    }

    #[test]
    fn a_client_installs_the_frame_a_hello_gets() {
        let file = TempFile::new("frame");
        let mut router = Router::init(open(&file), first_schema(), CONFIG, 0).unwrap();
        let second = router
            .schema()
            .add_database(
                Database {
                    name: "b".into(),
                    url: "postgres://b".into(),
                },
                router.next_version(),
            )
            .0;
        router.install(second, 1).unwrap();

        let frame = router
            .hello(ClientId(9), Version(1), 2)
            .unwrap()
            .expect("a client at version 1 is behind");
        let (message, used) = Message::decode(&frame).unwrap().unwrap();
        assert_eq!(used, frame.len(), "the whole frame is one message");
        let Message::Schema { ttl_ms, schema } = message else {
            panic!("a client that is behind gets a schema");
        };
        assert_eq!(ttl_ms, 5_000, "the lease");
        assert_eq!(schema.version(), Version(2), "the newest version");
        assert_eq!(schema.databases().len(), 2, "with both databases");
    }

    #[test]
    fn a_router_does_not_start_on_a_damaged_file() {
        let file = TempFile::new("damaged");
        drop(
            Router::init(open(&file), first_schema(), CONFIG, 0)
                .unwrap()
                .into_store()
                .unwrap(),
        );
        let connection = rusqlite::Connection::open(&file.0).unwrap();
        connection
            .execute("UPDATE schemas SET bytes = x'0102'", [])
            .unwrap();
        drop(connection);

        let result = Router::open(open(&file), CONFIG, 1);
        assert!(
            result.is_err(),
            "a router never starts empty on a store it cannot read"
        );
    }
}
