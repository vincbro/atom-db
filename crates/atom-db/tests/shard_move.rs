//! A whole shard move over real TCP, with writers running the whole time.
//!
//! The correctness criterion of every run: after the move no row is lost, no row sits
//! on a database the final routing does not name for it, and the source holds nothing
//! of the range it gave up.

#[cfg(test)]
mod tests {
    use std::{
        collections::{BTreeMap, HashMap},
        future::Future,
        io,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, AtomicU64, Ordering},
        },
        time::Duration,
    };

    use atom_client::{Client, Mode, Policy};
    use atom_core::{
        Database, DatabaseId, Message, Range, Route, RouteHash, Schema, Version, checksum::Row,
    };
    use atom_router::{
        Config, Data, MemoryData, MemoryStore, Router, Server,
        mover::{Error as MoveError, Mover, Settings},
    };
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
        task::JoinHandle,
        time,
    };

    const SOURCE: DatabaseId = DatabaseId(0);
    const TARGET: DatabaseId = DatabaseId(1);
    const WRITERS: u64 = 4;
    const SETTINGS: Settings = Settings {
        lock_timeout_ms: 5_000,
        depth: 8,
        confirm_within: Duration::from_secs(5),
        ack_within: Duration::from_secs(5),
    };

    fn database(name: &str) -> Database {
        Database {
            name: name.into(),
            url: format!("postgres://{name}").into(),
        }
    }

    /// Two databases, `a` holding the whole hash space and `b` holding nothing yet.
    fn first_schema() -> Schema {
        let (schema, _) = Schema::new(
            Version(1),
            4,
            Box::from([Route {
                range: Range {
                    first: RouteHash(0),
                    last: RouteHash(u64::MAX),
                },
                database: SOURCE,
            }]),
            HashMap::new(),
            Box::from([Some(database("a"))]),
        )
        .expect("one route over everything is valid")
        .add_database(database("b"), Version(1));
        schema
    }

    fn upper_half() -> Range {
        Range {
            first: RouteHash(1 << 63),
            last: RouteHash(u64::MAX),
        }
    }

    /// A hash spread over the whole space from a counter.
    fn hash_of(counter: u64) -> RouteHash {
        RouteHash::of_bytes(&counter.to_be_bytes())
    }

    fn row(counter: u64) -> Row {
        Row {
            hash: hash_of(counter),
            key: counter,
            digest: counter.wrapping_mul(31),
        }
    }

    async fn start() -> (Arc<Server<MemoryStore>>, String) {
        let config = Config {
            ttl_ms: 5_000,
            margin_ms: 500,
        };
        let router = Router::init(MemoryStore::new(), first_schema(), config, 0).unwrap();
        let server = Arc::new(Server::new(router));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let running = Arc::clone(&server);
        tokio::spawn(async move { running.serve(listener).await });
        (server, address)
    }

    /// Writes new rows through the guard until told to stop, and logs each one it wrote.
    async fn write_until(
        client: Arc<Client>,
        data: Arc<MemoryData>,
        counter: Arc<AtomicU64>,
        written: Arc<Mutex<Vec<Row>>>,
        stop: Arc<AtomicBool>,
    ) {
        while !stop.load(Ordering::SeqCst) {
            let row = row(counter.fetch_add(1, Ordering::SeqCst));
            let write = client.write(row.hash).await.unwrap();
            data.put(write.database(), row);
            // logged while the write is still in flight, as a client acks after the write
            written.lock().unwrap().push(row);
            drop(write);
            time::sleep(Duration::from_micros(200)).await;
        }
    }

    /// Every row `held` holds is on `database` in the routing of `schema`.
    fn assert_named_by(schema: &Schema, database: DatabaseId, held: &BTreeMap<(u64, u64), u64>) {
        for &(hash, _) in held.keys() {
            assert_eq!(
                schema.lookup(RouteHash(hash)),
                database,
                "every row is on the database the final routing names"
            );
        }
    }

    fn rows_of(data: &MemoryData, database: DatabaseId) -> BTreeMap<(u64, u64), u64> {
        data.all(database)
            .into_iter()
            .map(|row| ((row.hash.0, row.key), row.digest))
            .collect()
    }

    fn frame(message: &Message) -> Vec<u8> {
        let mut bytes = Vec::new();
        message.extend_frame(&mut bytes).unwrap();
        bytes
    }

    /// What the silent client answers: it installs schemas and confirms locks.
    fn answer(message: Message) -> Option<Message> {
        match message {
            Message::Schema { schema, .. } => Some(Message::Ack {
                version: schema.version(),
            }),
            Message::Lock { lock, .. } => Some(Message::LockConfirm { id: lock.id }),
            _ => None,
        }
    }

    async fn run_silent(mut stream: TcpStream) {
        let mut buffered = Vec::new();
        let mut chunk = [0_u8; 4096];
        loop {
            let read = match stream.read(&mut chunk).await {
                Ok(0) | Err(_) => return,
                Ok(read) => read,
            };
            buffered.extend_from_slice(&chunk[..read]);
            reply_to_all(&mut stream, &mut buffered).await;
        }
    }

    async fn reply_to_all(stream: &mut TcpStream, buffered: &mut Vec<u8>) {
        while let Ok(Some((message, used))) = Message::decode(buffered) {
            buffered.drain(..used);
            if let Some(reply) = answer(message) {
                stream.write_all(&frame(&reply)).await.unwrap();
            }
        }
    }

    /// A push client that never acks an unlock.
    async fn silent_client(address: &str) -> JoinHandle<()> {
        let mut stream = TcpStream::connect(address).await.unwrap();
        let hello = Message::Hello {
            version: Version(0),
        };
        stream.write_all(&frame(&hello)).await.unwrap();
        tokio::spawn(run_silent(stream))
    }

    /// Memory data with faults a test switches on: a row that lands on the source while
    /// the baseline is being copied, writes that reach the source after the routing has
    /// switched, writes to one database that are silently dropped,
    /// and deletes on one database that fail.
    struct Faulty {
        inner: MemoryData,
        late: Mutex<Option<Row>>,
        stray: Mutex<Option<Stray>>,
        drop_writes_to: Option<DatabaseId>,
        fail_deletes_on: Option<DatabaseId>,
    }

    /// Rows a stale client writes to the source once `server` has switched the routing.
    struct Stray {
        server: Arc<Server<MemoryStore>>,
        rows: Vec<Row>,
        removed: Vec<Row>,
    }

    impl Faulty {
        fn new() -> Self {
            Self {
                inner: MemoryData::new(),
                late: Mutex::new(None),
                stray: Mutex::new(None),
                drop_writes_to: None,
                fail_deletes_on: None,
            }
        }

        /// `count` rows on the source, as an application would have written them.
        fn with_rows(count: u64) -> Self {
            let faulty = Self::new();
            for counter in 0..count {
                faulty.inner.put(SOURCE, row(counter));
            }
            faulty
        }
    }

    impl Data for Faulty {
        type Error = io::Error;

        fn rows(
            &self,
            database: DatabaseId,
            range: Range,
        ) -> impl Future<Output = Result<Vec<Row>, io::Error>> + Send {
            self.read_rows(database, range)
        }

        fn copy(
            &self,
            source: DatabaseId,
            target: DatabaseId,
            rows: &[Row],
        ) -> impl Future<Output = Result<(), io::Error>> + Send {
            self.copy_rows(source, target, rows)
        }

        fn delete(
            &self,
            database: DatabaseId,
            rows: &[Row],
        ) -> impl Future<Output = Result<(), io::Error>> + Send {
            self.delete_rows(database, rows)
        }
    }

    impl Faulty {
        async fn read_rows(
            &self,
            database: DatabaseId,
            range: Range,
        ) -> Result<Vec<Row>, io::Error> {
            if database == SOURCE {
                self.write_strays().await;
            }
            let rows = self.inner.rows(database, range).await;
            Ok(rows.expect("memory data cannot fail"))
        }

        async fn write_strays(&self) {
            let switched = |stray: &mut Stray| stray.server.version() > Version(1);
            let taken = self.stray.lock().unwrap().take_if(switched);
            let Some(stray) = taken else {
                return;
            };
            for row in stray.rows {
                self.inner.put(SOURCE, row);
            }
            self.inner
                .delete(SOURCE, &stray.removed)
                .await
                .expect("memory data cannot fail");
        }

        async fn copy_rows(
            &self,
            source: DatabaseId,
            target: DatabaseId,
            rows: &[Row],
        ) -> Result<(), io::Error> {
            if self.drop_writes_to != Some(target) {
                self.inner
                    .copy(source, target, rows)
                    .await
                    .expect("memory data cannot fail");
            }
            let late = self.late.lock().unwrap().take();
            if let Some(row) = late {
                self.inner.put(SOURCE, row);
            }
            Ok(())
        }

        async fn delete_rows(&self, database: DatabaseId, rows: &[Row]) -> Result<(), io::Error> {
            if self.fail_deletes_on == Some(database) {
                return Err(io::Error::other("the delete was refused"));
            }
            self.inner
                .delete(database, rows)
                .await
                .expect("memory data cannot fail");
            Ok(())
        }
    }

    /// A row that routes to the upper half, which no row of `with_rows(100)` is.
    fn late_row() -> Row {
        (1_000..2_000)
            .map(row)
            .find(|row| upper_half().contains(row.hash))
            .expect("half of all hashes are in the upper half")
    }

    fn in_upper_half(rows: Vec<Row>) -> Vec<Row> {
        rows.into_iter()
            .filter(|row| upper_half().contains(row.hash))
            .collect()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_range_moves_while_clients_write_and_nothing_is_lost() {
        let (server, address) = start().await;
        let data = Arc::new(MemoryData::new());
        let counter = Arc::new(AtomicU64::new(0));
        let written = Arc::new(Mutex::new(Vec::new()));
        // 2000 rows to start with, all on the source
        let initial: Vec<Row> = (0..2_000)
            .map(|_| row(counter.fetch_add(1, Ordering::SeqCst)))
            .collect();
        for row in &initial {
            data.put(SOURCE, *row);
        }

        let mode = Mode::Push {
            policy: Policy::Strict,
        };
        let mut clients = Vec::new();
        for _ in 0..3 {
            clients.push(Arc::new(Client::connect(&address, mode).await.unwrap()));
        }
        let stop = Arc::new(AtomicBool::new(false));
        let writers: Vec<_> = (0..WRITERS)
            .map(|index| {
                let client = Arc::clone(&clients[usize::try_from(index).unwrap() % clients.len()]);
                tokio::spawn(write_until(
                    client,
                    Arc::clone(&data),
                    Arc::clone(&counter),
                    Arc::clone(&written),
                    Arc::clone(&stop),
                ))
            })
            .collect();
        time::sleep(Duration::from_millis(100)).await;

        let mover = Mover::new(&server, &*data, SETTINGS);
        let report = mover
            .split(upper_half(), SOURCE, TARGET)
            .await
            .expect("the move completes");
        time::sleep(Duration::from_millis(100)).await;
        stop.store(true, Ordering::SeqCst);
        for writer in writers {
            writer.await.unwrap();
        }

        let schema = server.schema();
        assert_eq!(
            schema.version(),
            Version(2),
            "the move installed one version"
        );
        let source = rows_of(&data, SOURCE);
        let target = rows_of(&data, TARGET);
        assert!(
            source
                .keys()
                .all(|&(hash, _)| !upper_half().contains(RouteHash(hash))),
            "the source holds nothing of the range it gave up"
        );
        assert_named_by(&schema, SOURCE, &source);
        assert_named_by(&schema, TARGET, &target);
        let mut expected: BTreeMap<(u64, u64), u64> = BTreeMap::new();
        for row in initial.iter().chain(written.lock().unwrap().iter()) {
            expected.insert((row.hash.0, row.key), row.digest);
        }
        let held: BTreeMap<_, _> = source.into_iter().chain(target).collect();
        assert_eq!(
            held, expected,
            "no row was lost and none appeared from nowhere"
        );
        assert_eq!(
            report.wrong_shard_writes, 0,
            "no write reached the source after the comparison"
        );
        assert!(
            report.copied > 0,
            "the baseline copy moved the rows that were there"
        );
        assert!(!written.lock().unwrap().is_empty(), "the writers did write");
    }

    #[tokio::test]
    async fn a_move_that_cannot_confirm_aborts_and_leaves_the_data_alone() {
        let (server, address) = start().await;
        let data = MemoryData::new();
        for index in 0..100 {
            data.put(SOURCE, row(index));
        }
        let client = Client::connect(
            &address,
            Mode::Push {
                policy: Policy::Strict,
            },
        )
        .await
        .unwrap();
        // a write in flight that is never finished, so the lock cannot drain
        let stuck = client.write(RouteHash(u64::MAX)).await.unwrap();

        let settings = Settings {
            confirm_within: Duration::from_millis(200),
            lock_timeout_ms: 300,
            ..SETTINGS
        };
        let result = Mover::new(&server, &data, settings)
            .split(upper_half(), SOURCE, TARGET)
            .await;
        drop(stuck);
        assert!(result.is_err(), "the lock was not confirmed");
        assert_eq!(
            server.schema().version(),
            Version(1),
            "nothing was switched"
        );
        assert!(
            data.all(TARGET).is_empty(),
            "the copy on the target was removed"
        );
        assert_eq!(data.all(SOURCE).len(), 100, "the source kept every row");
    }

    /// One write, started only when the lock is there to hold it.
    async fn write_once_locked(client: Arc<Client>) {
        let hash = RouteHash(u64::MAX);
        while !client.guard().is_held(hash) {
            time::sleep(Duration::from_millis(1)).await;
        }
        drop(client.write(hash).await.unwrap());
    }

    #[tokio::test]
    async fn a_write_that_waits_at_the_lock_is_counted() {
        let (server, address) = start().await;
        let data = MemoryData::new();
        let mode = Mode::Push {
            policy: Policy::Strict,
        };
        let client = Arc::new(Client::connect(&address, mode).await.unwrap());
        // keeps the lock from draining until the second write is waiting at it
        let first = client.write(RouteHash(u64::MAX)).await.unwrap();
        let late = Arc::clone(&client);
        let second = tokio::spawn(write_once_locked(late));

        let mover = Mover::new(&server, &data, SETTINGS);
        let release = async {
            time::sleep(Duration::from_millis(100)).await;
            drop(first);
        };
        let (report, ()) = tokio::join!(mover.split(upper_half(), SOURCE, TARGET), release);
        second.await.unwrap();

        assert_eq!(report.unwrap().held_writes, 1, "one write waited");
    }

    #[tokio::test]
    async fn a_row_written_during_the_copy_is_corrected_under_the_lock() {
        let (server, _) = start().await;
        let data = Faulty::with_rows(100);
        let late = late_row();
        *data.late.lock().unwrap() = Some(late);

        let report = Mover::new(&server, &data, SETTINGS)
            .split(upper_half(), SOURCE, TARGET)
            .await
            .expect("the move completes");

        assert_eq!(
            report.corrected, 1,
            "the lock-time comparison found the late row"
        );
        assert!(
            data.inner.all(TARGET).contains(&late),
            "the late row reached the target"
        );
        assert!(
            in_upper_half(data.inner.all(SOURCE)).is_empty(),
            "the source gave up the range"
        );
    }

    #[tokio::test]
    async fn writes_to_the_source_after_the_switch_are_counted_and_kept() {
        let (server, _) = start().await;
        let data = Faulty::with_rows(100);
        let inserted = late_row();
        let moving = in_upper_half(data.inner.all(SOURCE));
        let (mut updated, removed) = (moving[0], moving[1]);
        updated.digest += 1;
        *data.stray.lock().unwrap() = Some(Stray {
            server: Arc::clone(&server),
            rows: vec![inserted, updated],
            removed: vec![removed],
        });

        let report = Mover::new(&server, &data, SETTINGS)
            .split(upper_half(), SOURCE, TARGET)
            .await
            .expect("the move completes");

        assert_eq!(
            report.wrong_shard_writes, 3,
            "one insert, one update and one delete"
        );
        let mut left = in_upper_half(data.inner.all(SOURCE));
        left.sort_by_key(|row| row.key);
        let mut strays = vec![inserted, updated];
        strays.sort_by_key(|row| row.key);
        assert_eq!(left, strays, "the prune keeps only the stray writes");
    }

    #[tokio::test]
    async fn a_failure_after_the_unlock_does_not_remove_the_only_copy() {
        let (server, _) = start().await;
        let mut data = Faulty::with_rows(100);
        data.fail_deletes_on = Some(SOURCE);
        let wanted = in_upper_half(data.inner.all(SOURCE));
        assert!(!wanted.is_empty(), "some rows are in the range");

        let result = Mover::new(&server, &data, SETTINGS)
            .split(upper_half(), SOURCE, TARGET)
            .await;

        assert!(
            matches!(result, Err(MoveError::Data(_))),
            "the prune failed, got {result:?}"
        );
        assert_eq!(
            server.schema().version(),
            Version(2),
            "the routing switched"
        );
        assert_eq!(
            data.inner.all(TARGET),
            wanted,
            "the target still holds the range the routing names it for"
        );
    }

    #[tokio::test]
    async fn a_client_that_does_not_ack_in_time_leaves_both_copies() {
        let (server, address) = start().await;
        let data = Faulty::with_rows(100);
        let client = silent_client(&address).await;
        while server.pushed_clients() != 1 {
            time::sleep(Duration::from_millis(1)).await;
        }
        let settings = Settings {
            ack_within: Duration::from_millis(300),
            ..SETTINGS
        };

        let result = Mover::new(&server, &data, settings)
            .split(upper_half(), SOURCE, TARGET)
            .await;

        client.abort();
        assert!(
            matches!(result, Err(MoveError::NotAcked(_))),
            "the ack was not in time, got {result:?}"
        );
        assert_eq!(
            data.inner.all(SOURCE).len(),
            100,
            "the source keeps its rows"
        );
        assert_eq!(
            data.inner.all(TARGET),
            in_upper_half(data.inner.all(SOURCE)),
            "the target holds the range"
        );
    }

    #[tokio::test]
    async fn a_range_the_source_does_not_own_is_refused() {
        let (server, _) = start().await;
        let data = Faulty::with_rows(100);

        let result = Mover::new(&server, &data, SETTINGS)
            .split(upper_half(), TARGET, SOURCE)
            .await;

        assert!(
            matches!(result, Err(MoveError::NotOwned(_))),
            "the target owns nothing, got {result:?}"
        );
        assert_eq!(server.schema().version(), Version(1), "nothing was started");
        assert_eq!(
            data.inner.all(SOURCE).len(),
            100,
            "the data was not touched"
        );
    }

    #[tokio::test]
    async fn a_comparison_that_outlasts_the_lock_aborts_the_move() {
        let (server, _) = start().await;
        let data = Faulty::with_rows(100);
        let settings = Settings {
            lock_timeout_ms: 0,
            ..SETTINGS
        };

        let result = Mover::new(&server, &data, settings)
            .split(upper_half(), SOURCE, TARGET)
            .await;

        assert!(
            matches!(result, Err(MoveError::LockLapsed(_))),
            "the clients may have let go, got {result:?}"
        );
        assert_eq!(
            server.schema().version(),
            Version(1),
            "nothing was switched"
        );
    }

    #[tokio::test]
    async fn a_target_that_stays_different_aborts_the_move() {
        let (server, _) = start().await;
        let mut data = Faulty::with_rows(100);
        data.drop_writes_to = Some(TARGET);

        let result = Mover::new(&server, &data, SETTINGS)
            .split(upper_half(), SOURCE, TARGET)
            .await;

        assert!(
            matches!(result, Err(MoveError::StillDiffers(_))),
            "the copies cannot be made equal, got {result:?}"
        );
        assert_eq!(
            server.schema().version(),
            Version(1),
            "nothing was switched"
        );
        assert_eq!(
            data.inner.all(SOURCE).len(),
            100,
            "the source kept every row"
        );
    }
}
