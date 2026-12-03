use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
};

use atom_core::{Area, Lock, LockId, Message, Reason, Schema, Version};

use crate::{
    audit::{AuditEntry, AuditEvent},
    client::ClientId,
    journal::{MoveId, MoveRecord, MoveStep},
    store::Store,
};

mod error;
#[cfg(test)]
mod fuzz;
pub use error::{Error, Result};

/// Past this many entries the invariant check, which compares every pair or every
/// stored record, is skipped.
const CHECK_LIMIT: usize = 256;

/// Acks are logged in batches of this many, or sooner when something else is written.
const ACK_BATCH: usize = 256;

/// One message, already encoded as a frame. Every client that gets the same
/// message gets the same frame, so it is encoded once and shared.
pub type Frame = Arc<[u8]>;

/// How long a lease lasts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    /// The lease every schema the router sends carries.
    pub ttl_ms: u32,
    /// Extra time before the router counts a client as unable to use its schema.
    pub margin_ms: u32,
}

/// What the router knows about a connected client. It is rebuilt from `Hello`
/// after a restart and never stored.
#[derive(Clone, Copy, Debug)]
struct Client {
    version: Version,
    last_renewal_ms: u64,
    /// Whether its connection is up. A client without one is kept until its lease ends.
    connected: bool,
}

/// The single router: the authoritative schema, the clients that hold it, and the
/// journal of shard moves.
///
/// Time is passed in as `now_ms`, so a test decides what the clock says.
///
/// Invariants, which hold after every call, failed ones included, and which a
/// debug build checks:
/// - `schema` is the newest version in the store, and a version is written to the
///   store before it is `schema` or is returned to be sent.
/// - `frame` is `schema` encoded as the message every client gets, and `current`
///   is the answer to a check from a client that is not behind.
/// - No client holds, or has acked, a version above `schema`'s.
/// - A client that has disconnected is remembered, and waited for like any other,
///   until `expire` is called after its lease has ended: until then it may still
///   serve and write with what it holds.
/// - No two moves that hold an area (see [`MoveStep::is_active`]) overlap.
/// - `moves` is what the store holds: a move is stored with its step before the
///   step is acted on, and a move only goes forward.
/// - A lock frame is kept only for a move that is `Locked`.
///
/// An ack is the one thing logged late: it waits in memory until a batch is full or
/// something else is written, since a client does not wait for its ack to be on disk.
#[derive(Debug)]
pub struct Router<S: Store> {
    store: S,
    config: Config,
    schema: Schema,
    frame: Frame,
    current: Frame,
    clients: HashMap<ClientId, Client>,
    moves: BTreeMap<MoveId, MoveRecord>,
    confirmed: HashMap<MoveId, HashSet<ClientId>>,
    /// The `Lock` of every move that is locked, for a client that connects meanwhile.
    locks: BTreeMap<MoveId, Frame>,
    /// The writes the clients said had waited at each move's lock.
    held_writes: HashMap<MoveId, u64>,
    pending_acks: Vec<AuditEntry>,
}

impl<S: Store> Router<S> {
    /// Starts a router on an empty store, with `schema` as its first version.
    pub fn init(mut store: S, schema: Schema, config: Config, now_ms: u64) -> Result<Self> {
        if store.latest_schema()?.is_some() {
            return Err(Error::AlreadyInitialised);
        }
        let frame = schema_frame(&schema, config)?;
        let current = frame_of(&Message::Current)?;
        store.put_schema(&schema, now_ms)?;
        let router = Self::new(store, config, schema, (frame, current), BTreeMap::new());
        router.check_invariants();
        Ok(router)
    }

    /// Starts a router on the state a store holds. A store that cannot be read is
    /// an error and never an empty router, since an empty router would forget
    /// every database and version.
    ///
    /// A move that had not sent its unlock is aborted, because the clients that
    /// held its lock have timed out. One that had sent it stays, for the move
    /// orchestrator to finish.
    pub fn open(mut store: S, config: Config, now_ms: u64) -> Result<Self> {
        let schema = store.latest_schema()?.ok_or(Error::NotInitialised)?;
        let frame = schema_frame(&schema, config)?;
        let current = frame_of(&Message::Current)?;
        let mut moves = BTreeMap::new();
        for record in store.moves()? {
            let record = abort_unfinished(&mut store, record, now_ms)?;
            moves.insert(record.id, record);
        }
        let router = Self::new(store, config, schema, (frame, current), moves);
        router.check_invariants();
        Ok(router)
    }

    fn new(
        store: S,
        config: Config,
        schema: Schema,
        (frame, current): (Frame, Frame),
        moves: BTreeMap<MoveId, MoveRecord>,
    ) -> Self {
        Self {
            store,
            config,
            schema,
            frame,
            current,
            clients: HashMap::new(),
            moves,
            confirmed: HashMap::new(),
            locks: BTreeMap::new(),
            held_writes: HashMap::new(),
            pending_acks: Vec::with_capacity(ACK_BATCH),
        }
    }

    /// The store, for a restart, after the acks that were waiting are written.
    pub fn into_store(mut self) -> Result<S> {
        self.flush_acks()?;
        Ok(self.store)
    }

    #[must_use]
    pub fn schema(&self) -> &Schema {
        &self.schema
    }

    /// The version the next schema must have.
    #[must_use]
    pub fn next_version(&self) -> Version {
        Version(self.schema.version().0 + 1)
    }

    /// Every move that has begun, oldest first.
    pub fn moves(&self) -> impl Iterator<Item = &MoveRecord> {
        self.moves.values()
    }

    /// The audit log, oldest first, with the acks that were waiting.
    pub fn audit(&mut self) -> Result<Vec<AuditEntry>> {
        self.flush_acks()?;
        Ok(self.store.audit()?)
    }

    /// Makes `schema` the current version. It is written to the store first, so a
    /// restart never reuses or lowers a version, and a failed write changes nothing.
    pub fn install(&mut self, schema: Schema, now_ms: u64) -> Result<()> {
        let result = self.try_install(schema, now_ms);
        self.check_invariants();
        result
    }

    fn try_install(&mut self, schema: Schema, now_ms: u64) -> Result<()> {
        if schema.version() <= self.schema.version() {
            return Err(Error::NotNewer {
                current: self.schema.version().0,
                got: schema.version().0,
            });
        }
        let frame = schema_frame(&schema, self.config)?;
        self.flush_acks()?;
        self.store.put_schema(&schema, now_ms)?;
        self.schema = schema;
        self.frame = frame;
        Ok(())
    }

    /// A client connects and states its version. It gets the schema if it is
    /// behind, as the frame every client gets.
    pub fn hello(
        &mut self,
        client: ClientId,
        version: Version,
        now_ms: u64,
    ) -> Result<Option<Frame>> {
        let result = self.try_hello(client, version, now_ms);
        self.check_invariants();
        result
    }

    fn try_hello(
        &mut self,
        client: ClientId,
        version: Version,
        now_ms: u64,
    ) -> Result<Option<Frame>> {
        self.refuse_ahead(client, version)?;
        self.clients.insert(
            client,
            Client {
                version,
                last_renewal_ms: now_ms,
                connected: true,
            },
        );
        Ok((version < self.schema.version()).then(|| Arc::clone(&self.frame)))
    }

    /// A client that is not registered for pushes asks whether `version` is current:
    /// it gets the schema if it is behind, and the shared `Current` frame if not.
    pub fn check(&self, version: Version) -> Result<Frame> {
        if version > self.schema.version() {
            return Err(Error::ClientAhead {
                client: ClientId(0),
                claimed: version.0,
                current: self.schema.version().0,
            });
        }
        let frame = if version < self.schema.version() {
            &self.frame
        } else {
            &self.current
        };
        Ok(Arc::clone(frame))
    }

    /// A client's connection has ended. Its record stays until its lease ends, and it
    /// says `Hello` again, as a new client, if it returns.
    pub fn disconnect(&mut self, client: ClientId, now_ms: u64) {
        if let Some(held) = self.clients.get_mut(&client) {
            held.connected = false;
        }
        self.expire(now_ms);
    }

    /// Forgets the disconnected clients whose lease has ended by `now_ms`.
    pub fn expire(&mut self, now_ms: u64) {
        let config = self.config;
        self.clients
            .retain(|_, held| held.connected || now_ms < lease_end(held, config));
        self.check_invariants();
    }

    /// When the next disconnected client's lease ends, if any is waiting for that.
    #[must_use]
    pub fn next_expiry_ms(&self) -> Option<u64> {
        self.clients
            .values()
            .filter(|held| !held.connected)
            .map(|held| lease_end(held, self.config))
            .min()
    }

    /// A client asks for its lease to be renewed.
    pub fn renew(&mut self, client: ClientId, now_ms: u64) -> Result<()> {
        self.clients
            .get_mut(&client)
            .ok_or(Error::UnknownClient(client))?
            .last_renewal_ms = now_ms;
        Ok(())
    }

    /// A client has installed `version`. It is logged, in a batch.
    pub fn ack(&mut self, client: ClientId, version: Version, now_ms: u64) -> Result<()> {
        let result = self.try_ack(client, version, now_ms);
        self.check_invariants();
        result
    }

    fn try_ack(&mut self, client: ClientId, version: Version, now_ms: u64) -> Result<()> {
        self.refuse_ahead(client, version)?;
        let held = self
            .clients
            .get_mut(&client)
            .ok_or(Error::UnknownClient(client))?;
        held.version = held.version.max(version);
        self.pending_acks.push(AuditEntry {
            at_ms: now_ms,
            event: AuditEvent::Ack { client, version },
        });
        if self.pending_acks.len() >= ACK_BATCH {
            self.flush_acks()?;
        }
        Ok(())
    }

    /// The current schema for `client`, which gets a new lease with it.
    pub fn schema_for(&mut self, client: ClientId, now_ms: u64) -> Result<Frame> {
        self.clients
            .get_mut(&client)
            .ok_or(Error::UnknownClient(client))?
            .last_renewal_ms = now_ms;
        Ok(Arc::clone(&self.frame))
    }

    /// The clients that have not yet got the current version.
    pub fn clients_behind(&self) -> impl Iterator<Item = ClientId> {
        let current = self.schema.version();
        self.clients
            .iter()
            .filter(move |(_, client)| client.version < current)
            .map(|(id, _)| *id)
    }

    /// When `client`'s lease has surely run out: its last renewal, plus the lease,
    /// plus the margin. Until then it may still serve with its old schema.
    #[must_use]
    pub fn lease_end_ms(&self, client: ClientId) -> Option<u64> {
        Some(lease_end(self.clients.get(&client)?, self.config))
    }

    /// Answers what a client sent. A message that only the router sends is refused.
    pub fn handle(
        &mut self,
        client: ClientId,
        message: &Message,
        now_ms: u64,
    ) -> Result<Option<Frame>> {
        match message {
            Message::Hello { version } => self.hello(client, *version, now_ms),
            Message::Check { version } => self.check(*version).map(Some),
            Message::Renew => self
                .renew(client, now_ms)
                .map(|()| Some(Arc::clone(&self.current))),
            Message::Ack { version } => self.ack(client, *version, now_ms).map(|()| None),
            Message::LockConfirm { id } => self.lock_confirmed(client, MoveId(id.0)).map(|()| None),
            Message::Released { id, held } => {
                self.released(MoveId(id.0), *held);
                Ok(None)
            }
            Message::Schema { .. }
            | Message::Lock { .. }
            | Message::Unlock { .. }
            | Message::Current => Err(Error::Unexpected),
        }
    }

    /// Starts a move that holds `area`, and returns the lock to send. It is
    /// refused while another move holds any part of the area.
    pub fn begin_move(&mut self, area: Area, reason: Reason, now_ms: u64) -> Result<MoveRecord> {
        let result = self.try_begin_move(area, reason, now_ms);
        self.check_invariants();
        result
    }

    fn try_begin_move(&mut self, area: Area, reason: Reason, now_ms: u64) -> Result<MoveRecord> {
        if let Some(held) = self
            .moves
            .values()
            .find(|held| held.step.is_active() && held.lock.area.overlaps(area))
        {
            return Err(Error::Overlap(held.id));
        }
        let id = MoveId(self.moves.keys().next_back().map_or(1, |last| last.0 + 1));
        let record = MoveRecord {
            id,
            lock: Lock {
                id: LockId(id.0),
                area,
                reason,
            },
            step: MoveStep::Copying,
        };
        self.flush_acks()?;
        self.store.put_move(record, now_ms)?;
        self.moves.insert(id, record);
        Ok(record)
    }

    /// Moves a move forward, or aborts it. The step is stored before this returns.
    /// `UnlockSent` goes through [`Router::unlock`].
    pub fn advance_move(&mut self, id: MoveId, step: MoveStep, now_ms: u64) -> Result<()> {
        if step == MoveStep::UnlockSent {
            return Err(Error::UseUnlock);
        }
        self.set_step(id, step, now_ms)
    }

    /// Ends a lock by switching to `schema`: the new version is stored, then the
    /// step `UnlockSent` is journaled, and only then is the message returned to be
    /// sent, as the one frame every client gets. A restart between the two leaves
    /// the move aborted and the new version in force, which the checksums already
    /// allow.
    pub fn unlock(&mut self, id: MoveId, schema: Schema, now_ms: u64) -> Result<Frame> {
        let result = self.try_unlock(id, schema, now_ms);
        self.check_invariants();
        result
    }

    fn try_unlock(&mut self, id: MoveId, schema: Schema, now_ms: u64) -> Result<Frame> {
        let record = *self.moves.get(&id).ok_or(Error::UnknownMove(id))?;
        if !record.step.can_become(MoveStep::UnlockSent) {
            return Err(Error::IllegalStep {
                id,
                from: record.step,
                to: MoveStep::UnlockSent,
            });
        }
        let frame = frame_of(&Message::Unlock {
            id: record.lock.id,
            ttl_ms: self.config.ttl_ms,
            schema: schema.clone(),
        })?;
        self.install(schema, now_ms)?;
        self.set_step(id, MoveStep::UnlockSent, now_ms)?;
        Ok(frame)
    }

    /// A client holds the lock of move `id` and has drained it.
    pub fn lock_confirmed(&mut self, client: ClientId, id: MoveId) -> Result<()> {
        if !self
            .moves
            .get(&id)
            .is_some_and(|held| held.step.is_active())
        {
            return Err(Error::UnknownMove(id));
        }
        self.confirmed.entry(id).or_default().insert(client);
        Ok(())
    }

    /// The `Lock` message for move `id`, asking clients to hold its area for at most
    /// `timeout_ms`. It is one frame, the same for every client. For a move that is
    /// `Locked` it is also kept, for [`Router::held_locks`].
    pub fn lock_frame(&mut self, id: MoveId, timeout_ms: u32) -> Result<Frame> {
        let record = self.moves.get(&id).ok_or(Error::UnknownMove(id))?;
        let frame = frame_of(&Message::Lock {
            lock: record.lock,
            timeout_ms,
        })?;
        if record.step == MoveStep::Locked {
            self.locks.insert(id, Arc::clone(&frame));
        }
        self.check_invariants();
        Ok(frame)
    }

    /// The `Lock` message of every move that is locked now. A client that connects
    /// gets these before the schema, so it holds the areas before it serves.
    pub fn held_locks(&self) -> impl Iterator<Item = &Frame> {
        self.locks.values()
    }

    /// The clients that have not yet confirmed the lock of move `id`.
    pub fn unconfirmed(&self, id: MoveId) -> impl Iterator<Item = ClientId> {
        let confirmed = self.confirmed.get(&id);
        self.clients
            .keys()
            .copied()
            .filter(move |client| !confirmed.is_some_and(|set| set.contains(client)))
    }

    /// How many clients have confirmed the lock of move `id`.
    #[must_use]
    pub fn confirmations(&self, id: MoveId) -> usize {
        self.confirmed.get(&id).map_or(0, HashSet::len)
    }

    /// A client says `held` writes had waited at the lock of move `id`. One for a
    /// move the router does not know is dropped, since it is only a measurement.
    pub fn released(&mut self, id: MoveId, held: u32) {
        if self.moves.contains_key(&id) {
            *self.held_writes.entry(id).or_default() += u64::from(held);
        }
    }

    /// The writes that waited at the lock of move `id`, as far as the clients have
    /// said. A client that goes before its unlock is not in it.
    #[must_use]
    pub fn held_writes(&self, id: MoveId) -> u64 {
        self.held_writes.get(&id).copied().unwrap_or_default()
    }

    /// Writes the acks that wait in memory.
    pub fn flush_acks(&mut self) -> Result<()> {
        if self.pending_acks.is_empty() {
            return Ok(());
        }
        self.store.append_audit(&self.pending_acks)?;
        self.pending_acks.clear();
        Ok(())
    }

    fn set_step(&mut self, id: MoveId, step: MoveStep, now_ms: u64) -> Result<()> {
        let result = self.try_set_step(id, step, now_ms);
        self.check_invariants();
        result
    }

    fn try_set_step(&mut self, id: MoveId, step: MoveStep, now_ms: u64) -> Result<()> {
        let record = *self.moves.get(&id).ok_or(Error::UnknownMove(id))?;
        if !record.step.can_become(step) {
            return Err(Error::IllegalStep {
                id,
                from: record.step,
                to: step,
            });
        }
        let next = MoveRecord { step, ..record };
        self.flush_acks()?;
        self.store.put_move(next, now_ms)?;
        self.moves.insert(id, next);
        if step != MoveStep::Locked {
            self.locks.remove(&id);
        }
        if !step.is_active() {
            self.confirmed.remove(&id);
        }
        Ok(())
    }

    fn refuse_ahead(&self, client: ClientId, version: Version) -> Result<()> {
        if version > self.schema.version() {
            return Err(Error::ClientAhead {
                client,
                claimed: version.0,
                current: self.schema.version().0,
            });
        }
        Ok(())
    }

    /// Does nothing in a release build. The store is read only when it can be: a
    /// store that cannot be read is the store's error to report, not this check's.
    fn check_invariants(&self) {
        if !cfg!(debug_assertions) {
            return;
        }
        if self.clients.len() <= CHECK_LIMIT {
            for client in self.clients.values() {
                assert!(
                    client.version <= self.schema.version(),
                    "no client is ahead of the router"
                );
            }
        }
        assert!(
            self.locks.keys().all(|id| {
                self.moves
                    .get(id)
                    .is_some_and(|held| held.step == MoveStep::Locked)
            }),
            "a lock frame is kept only for a locked move"
        );
        if let Ok(stored) = self.store.latest_version() {
            assert_eq!(
                stored,
                Some(self.schema.version()),
                "the schema is the newest version in the store"
            );
        }
        if self.moves.len() > CHECK_LIMIT {
            return;
        }
        if let Ok(stored) = self.store.moves() {
            assert!(
                stored.iter().eq(self.moves.values()),
                "the moves are what the store holds"
            );
        }
        let active: Vec<_> = self
            .moves
            .values()
            .filter(|held| held.step.is_active())
            .collect();
        for (position, one) in active.iter().enumerate() {
            for other in &active[position + 1..] {
                assert!(
                    !one.lock.area.overlaps(other.lock.area),
                    "no two active moves hold the same cell"
                );
            }
        }
    }
}

fn lease_end(client: &Client, config: Config) -> u64 {
    client.last_renewal_ms + u64::from(config.ttl_ms) + u64::from(config.margin_ms)
}

/// A move that had not sent its unlock when the router stopped is given up and
/// stored as aborted.
fn abort_unfinished(store: &mut impl Store, record: MoveRecord, now_ms: u64) -> Result<MoveRecord> {
    if !matches!(record.step, MoveStep::Copying | MoveStep::Locked) {
        return Ok(record);
    }
    let aborted = MoveRecord {
        step: MoveStep::Aborted,
        ..record
    };
    store.put_move(aborted, now_ms)?;
    Ok(aborted)
}

fn frame_of(message: &Message) -> Result<Frame> {
    let mut bytes = Vec::new();
    message.extend_frame(&mut bytes)?;
    Ok(bytes.into())
}

/// The frame every client gets when it is sent `schema`.
fn schema_frame(schema: &Schema, config: Config) -> Result<Frame> {
    frame_of(&Message::Schema {
        ttl_ms: config.ttl_ms,
        schema: schema.clone(),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::HashMap;

    use atom_core::{Cell, Database, DatabaseId, Range, Reason, Route, RouteHash};

    use super::*;
    use crate::store::{self, MemoryStore, SqliteStore};

    const CONFIG: Config = Config {
        ttl_ms: 5_000,
        margin_ms: 500,
    };

    fn database(name: &str) -> Database {
        Database {
            name: name.into(),
            url: format!("postgres://{name}").into(),
        }
    }

    /// One database holding the whole hash space.
    pub(crate) fn first_schema() -> Schema {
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

    /// The message in a frame the router produced.
    fn decoded(frame: &Frame) -> Message {
        let (message, used) = Message::decode(frame)
            .expect("the router sends valid frames")
            .expect("a frame is whole");
        assert_eq!(used, frame.len(), "one message per frame");
        message
    }

    fn router() -> Router<MemoryStore> {
        Router::init(MemoryStore::new(), first_schema(), CONFIG, 0).expect("an empty store starts")
    }

    /// The next version, with a second database added.
    fn newer(router: &Router<impl Store>) -> Schema {
        router
            .schema()
            .add_database(database("b"), router.next_version())
            .0
    }

    fn cells(first: u32, last: u32) -> Area {
        if first == last {
            Area::Cell(Cell(first))
        } else {
            Area::Cells {
                first: Cell(first),
                last: Cell(last),
            }
        }
    }

    /// A store that fails every write after the first `writes` ones, like a
    /// crash at that point. Reads always work.
    struct Failing {
        inner: MemoryStore,
        writes: usize,
    }

    impl Failing {
        fn spend(&mut self) -> store::Result<()> {
            let Some(left) = self.writes.checked_sub(1) else {
                return Err(store::Error::Corrupt("injected failure"));
            };
            self.writes = left;
            Ok(())
        }
    }

    impl Store for Failing {
        fn latest_schema(&self) -> store::Result<Option<Schema>> {
            self.inner.latest_schema()
        }

        fn put_schema(&mut self, schema: &Schema, at_ms: u64) -> store::Result<()> {
            self.spend()?;
            self.inner.put_schema(schema, at_ms)
        }

        fn put_move(&mut self, record: MoveRecord, at_ms: u64) -> store::Result<()> {
            self.spend()?;
            self.inner.put_move(record, at_ms)
        }

        fn moves(&self) -> store::Result<Vec<MoveRecord>> {
            self.inner.moves()
        }

        fn latest_version(&self) -> store::Result<Option<Version>> {
            self.inner.latest_version()
        }

        fn append_audit(&mut self, entries: &[AuditEntry]) -> store::Result<()> {
            self.spend()?;
            self.inner.append_audit(entries)
        }

        fn audit(&self) -> store::Result<Vec<AuditEntry>> {
            self.inner.audit()
        }
    }

    #[test]
    fn a_store_that_was_never_written_is_not_a_router() {
        let result = Router::open(MemoryStore::new(), CONFIG, 0);
        assert!(
            matches!(result, Err(Error::NotInitialised)),
            "got {result:?}"
        );
    }

    #[test]
    fn a_store_that_holds_a_router_is_not_started_empty() {
        let store = router().into_store().unwrap();
        let result = Router::init(store, first_schema(), CONFIG, 0);
        assert!(
            matches!(result, Err(Error::AlreadyInitialised)),
            "got {result:?}"
        );
    }

    #[test]
    fn a_restart_keeps_the_version_and_never_reuses_it() {
        let mut router = router();
        let schema = newer(&router);
        router.install(schema.clone(), 1).unwrap();
        let mut restarted = Router::open(router.into_store().unwrap(), CONFIG, 2).unwrap();
        assert_eq!(
            restarted.schema().version(),
            Version(2),
            "the version survives"
        );
        let again = restarted.install(schema, 3);
        assert!(
            matches!(again, Err(Error::NotNewer { current: 2, got: 2 })),
            "got {again:?}"
        );
        assert_eq!(
            restarted.next_version(),
            Version(3),
            "the next one is above it"
        );
    }

    #[test]
    fn a_version_that_could_not_be_stored_is_not_installed() {
        let store = Failing {
            inner: MemoryStore::new(),
            writes: 1,
        };
        let mut router = Router::init(store, first_schema(), CONFIG, 0).unwrap();
        let schema = newer(&router);
        assert!(router.install(schema, 1).is_err(), "the second write fails");
        assert_eq!(
            router.schema().version(),
            Version(1),
            "the router still holds version 1"
        );
        let stored = router
            .into_store()
            .unwrap()
            .latest_schema()
            .unwrap()
            .unwrap();
        assert_eq!(stored.version(), Version(1), "and so does the store");
    }

    #[test]
    fn a_hello_gets_the_schema_only_when_behind() {
        let mut router = router();
        let schema = newer(&router);
        router.install(schema, 1).unwrap();
        let behind = router
            .hello(ClientId(1), Version(1), 2)
            .unwrap()
            .expect("a client that is behind gets the schema");
        assert!(
            matches!(decoded(&behind), Message::Schema { ttl_ms: 5_000, .. }),
            "the schema comes with a lease"
        );
        assert!(
            router.hello(ClientId(2), Version(2), 2).unwrap().is_none(),
            "level"
        );
        let ahead = router.hello(ClientId(3), Version(9), 2);
        assert!(
            matches!(
                ahead,
                Err(Error::ClientAhead {
                    claimed: 9,
                    current: 2,
                    ..
                })
            ),
            "got {ahead:?}"
        );
    }

    #[test]
    fn a_check_gets_the_schema_when_behind_and_the_shared_current_frame_when_not() {
        let mut router = router();
        let schema = newer(&router);
        router.install(schema, 1).unwrap();
        let behind = router.check(Version(1)).unwrap();
        assert!(
            matches!(decoded(&behind), Message::Schema { ttl_ms: 5_000, .. }),
            "a client at version 1 is sent version 2"
        );
        let current = router.check(Version(2)).unwrap();
        assert!(
            matches!(decoded(&current), Message::Current),
            "a client at 2 is current"
        );
        assert!(
            Arc::ptr_eq(&current, &router.check(Version(2)).unwrap()),
            "every current client gets the same frame"
        );
        let ahead = router.check(Version(3));
        assert!(
            matches!(
                ahead,
                Err(Error::ClientAhead {
                    claimed: 3,
                    current: 2,
                    ..
                })
            ),
            "got {ahead:?}"
        );
        assert_eq!(
            router.lease_end_ms(ClientId(0)),
            None,
            "a check registers nobody"
        );
    }

    #[test]
    fn a_client_that_disconnects_is_waited_for_until_its_lease_ends() {
        let mut router = router();
        router.hello(ClientId(1), Version(1), 0).unwrap();
        let schema = newer(&router);
        router.install(schema, 1).unwrap();
        assert_eq!(router.clients_behind().count(), 1, "client 1 is behind");
        router.disconnect(ClientId(1), 2);
        assert_eq!(
            router.clients_behind().count(),
            1,
            "its lease runs, so it may still use the old schema"
        );
        assert_eq!(router.next_expiry_ms(), Some(5_500), "ttl and margin");
        router.expire(5_499);
        assert_eq!(router.clients_behind().count(), 1, "one millisecond left");
        router.expire(5_500);
        assert_eq!(
            router.clients_behind().count(),
            0,
            "then it is waited for by no one"
        );
        assert_eq!(
            router.lease_end_ms(ClientId(1)),
            None,
            "and its lease is gone"
        );
    }

    #[test]
    fn a_lock_is_held_for_late_clients_only_while_its_move_is_locked() {
        let mut router = router();
        let record = router
            .begin_move(Area::Cell(Cell(2)), Reason::Split, 0)
            .unwrap();
        router.advance_move(record.id, MoveStep::Locked, 1).unwrap();
        let frame = router.lock_frame(record.id, 700).unwrap();
        assert!(router.held_locks().eq([&frame]), "kept while locked");

        let schema = newer(&router);
        router.unlock(record.id, schema, 2).unwrap();
        assert_eq!(router.held_locks().count(), 0, "gone with the unlock");
    }

    #[test]
    fn a_lock_is_one_frame_and_waits_for_every_client() {
        let mut router = router();
        let record = router
            .begin_move(Area::Cell(Cell(2)), Reason::Split, 0)
            .unwrap();
        router.hello(ClientId(1), Version(1), 0).unwrap();
        router.hello(ClientId(2), Version(1), 0).unwrap();

        let frame = router.lock_frame(record.id, 700).unwrap();
        assert!(
            matches!(
                decoded(&frame),
                Message::Lock { lock, timeout_ms: 700 } if lock == record.lock
            ),
            "the frame asks for the move's own lock, with the timeout"
        );
        assert_eq!(
            router.unconfirmed(record.id).count(),
            2,
            "nobody has confirmed"
        );
        router.lock_confirmed(ClientId(1), record.id).unwrap();
        let waiting: Vec<_> = router.unconfirmed(record.id).collect();
        assert_eq!(
            waiting,
            [ClientId(2)],
            "only the other client is waited for"
        );
        assert!(
            router.lock_frame(MoveId(99), 700).is_err(),
            "a move that does not exist has no lock"
        );
    }

    #[test]
    fn a_renewal_is_answered_with_current() {
        let mut router = router();
        router.hello(ClientId(1), Version(1), 0).unwrap();
        let reply = router.handle(ClientId(1), &Message::Renew, 100).unwrap();
        assert!(
            matches!(decoded(&reply.unwrap()), Message::Current),
            "the client learns the router is alive"
        );
        assert_eq!(router.lease_end_ms(ClientId(1)), Some(100 + 5_000 + 500));
        assert!(
            router.handle(ClientId(2), &Message::Renew, 100).is_err(),
            "a client that never said hello is refused"
        );
    }

    #[test]
    fn leases_are_not_kept_over_a_restart() {
        let mut router = router();
        router.hello(ClientId(1), Version(1), 100).unwrap();
        assert_eq!(
            router.lease_end_ms(ClientId(1)),
            Some(100 + 5_000 + 500),
            "ttl and margin"
        );
        router.renew(ClientId(1), 400).unwrap();
        assert_eq!(
            router.lease_end_ms(ClientId(1)),
            Some(400 + 5_500),
            "a renewal moves it"
        );
        let restarted = Router::open(router.into_store().unwrap(), CONFIG, 500).unwrap();
        assert_eq!(
            restarted.lease_end_ms(ClientId(1)),
            None,
            "the client has to say hello again"
        );
    }

    #[test]
    fn every_version_and_every_ack_is_in_the_audit_log() {
        let mut router = router();
        router.hello(ClientId(1), Version(1), 1).unwrap();
        let schema = newer(&router);
        router.install(schema, 2).unwrap();
        router.ack(ClientId(1), Version(2), 3).unwrap();
        let events: Vec<_> = router
            .audit()
            .unwrap()
            .into_iter()
            .map(|entry| entry.event)
            .collect();
        assert_eq!(
            events,
            [
                AuditEvent::Version(Version(1)),
                AuditEvent::Version(Version(2)),
                AuditEvent::Ack {
                    client: ClientId(1),
                    version: Version(2)
                },
            ],
            "in the order they happened"
        );
    }

    #[test]
    fn two_moves_cannot_hold_the_same_cell() {
        let mut router = router();
        let first = router.begin_move(cells(2, 5), Reason::Split, 1).unwrap();
        let overlap = router.begin_move(cells(5, 7), Reason::Move, 2);
        assert!(
            matches!(overlap, Err(Error::Overlap(held)) if held == first.id),
            "got {overlap:?}"
        );
        router
            .begin_move(cells(6, 7), Reason::Move, 3)
            .expect("a neighbour is free");
        router.advance_move(first.id, MoveStep::Aborted, 4).unwrap();
        router
            .begin_move(cells(5, 5), Reason::Move, 5)
            .expect("an aborted move frees its area");
    }

    #[test]
    fn a_move_only_goes_forward() {
        let mut router = router();
        let record = router.begin_move(cells(0, 0), Reason::Move, 1).unwrap();
        let skip = router.advance_move(record.id, MoveStep::Done, 2);
        assert!(
            matches!(skip, Err(Error::IllegalStep { .. })),
            "got {skip:?}"
        );
        let unlock = router.advance_move(record.id, MoveStep::UnlockSent, 2);
        assert!(matches!(unlock, Err(Error::UseUnlock)), "got {unlock:?}");
        router.advance_move(record.id, MoveStep::Locked, 3).unwrap();
        let back = router.advance_move(record.id, MoveStep::Copying, 4);
        assert!(
            matches!(back, Err(Error::IllegalStep { .. })),
            "got {back:?}"
        );
    }

    #[test]
    fn a_move_that_never_sent_its_unlock_is_aborted_by_a_restart() {
        let mut router = router();
        let copying = router.begin_move(cells(0, 1), Reason::Split, 1).unwrap();
        let locked = router.begin_move(cells(4, 5), Reason::Split, 2).unwrap();
        router.advance_move(locked.id, MoveStep::Locked, 3).unwrap();
        let restarted = Router::open(router.into_store().unwrap(), CONFIG, 4).unwrap();
        let steps: Vec<_> = restarted.moves().map(|held| (held.id, held.step)).collect();
        assert_eq!(
            steps,
            [
                (copying.id, MoveStep::Aborted),
                (locked.id, MoveStep::Aborted)
            ],
            "both are given up"
        );
        let stored = restarted.into_store().unwrap().moves().unwrap();
        assert!(
            stored.iter().all(|held| held.step == MoveStep::Aborted),
            "and the store says so"
        );
    }

    #[test]
    fn a_move_that_sent_its_unlock_survives_a_restart() {
        let mut router = router();
        let record = router.begin_move(cells(8, 15), Reason::Split, 1).unwrap();
        router.advance_move(record.id, MoveStep::Locked, 2).unwrap();
        let schema = newer(&router);
        let message = router.unlock(record.id, schema, 3).unwrap();
        assert!(
            matches!(decoded(&message), Message::Unlock { ttl_ms: 5_000, .. }),
            "the unlock comes with a lease"
        );
        let restarted = Router::open(router.into_store().unwrap(), CONFIG, 4).unwrap();
        let held = restarted.moves().next().unwrap();
        assert_eq!(
            held.step,
            MoveStep::UnlockSent,
            "it can no longer be aborted"
        );
        assert_eq!(
            restarted.schema().version(),
            Version(2),
            "and the new version is in force"
        );
    }

    #[test]
    fn a_crash_before_the_new_version_is_stored_leaves_the_old_one_and_an_aborted_move() {
        // writes: init schema, begin, lock, then the schema of the unlock fails
        let store = Failing {
            inner: MemoryStore::new(),
            writes: 3,
        };
        let mut router = Router::init(store, first_schema(), CONFIG, 0).unwrap();
        let record = router.begin_move(cells(8, 15), Reason::Split, 1).unwrap();
        router.advance_move(record.id, MoveStep::Locked, 2).unwrap();
        let schema = newer(&router);
        assert!(
            router.unlock(record.id, schema, 3).is_err(),
            "the schema write fails"
        );
        let Failing { inner, .. } = router.into_store().unwrap();
        let restarted = Router::open(inner, CONFIG, 4).unwrap();
        assert_eq!(
            restarted.schema().version(),
            Version(1),
            "the old version is in force"
        );
        assert_eq!(
            restarted.moves().next().unwrap().step,
            MoveStep::Aborted,
            "the move is given up"
        );
    }

    #[test]
    fn a_crash_between_the_version_and_the_journal_keeps_the_new_version() {
        // writes: init schema, begin, lock, the schema of the unlock, then the journal fails
        let store = Failing {
            inner: MemoryStore::new(),
            writes: 4,
        };
        let mut router = Router::init(store, first_schema(), CONFIG, 0).unwrap();
        let record = router.begin_move(cells(8, 15), Reason::Split, 1).unwrap();
        router.advance_move(record.id, MoveStep::Locked, 2).unwrap();
        let schema = newer(&router);
        assert!(
            router.unlock(record.id, schema, 3).is_err(),
            "the journal write fails"
        );
        let Failing { inner, .. } = router.into_store().unwrap();
        let restarted = Router::open(inner, CONFIG, 4).unwrap();
        assert_eq!(
            restarted.schema().version(),
            Version(2),
            "the version was written first"
        );
        assert_eq!(
            restarted.moves().next().unwrap().step,
            MoveStep::Aborted,
            "the move is given up"
        );
    }

    #[test]
    fn the_router_runs_on_a_sqlite_store_too() {
        let mut router = Router::init(
            SqliteStore::open_in_memory().unwrap(),
            first_schema(),
            CONFIG,
            0,
        )
        .unwrap();
        let record = router.begin_move(cells(1, 2), Reason::Move, 1).unwrap();
        router.advance_move(record.id, MoveStep::Locked, 2).unwrap();
        let restarted = Router::open(router.into_store().unwrap(), CONFIG, 3).unwrap();
        assert_eq!(
            restarted.moves().next().unwrap().step,
            MoveStep::Aborted,
            "as with the memory store"
        );
        assert_eq!(
            restarted.schema().version(),
            Version(1),
            "the schema came back from the file"
        );
    }
}
