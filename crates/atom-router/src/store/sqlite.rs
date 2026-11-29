use std::{cmp::Ordering, path::Path};

use atom_core::{Area, Cell, Lock, LockId, Reason, Schema, Version, wire};
use rusqlite::{Connection, OptionalExtension as _, params};

use super::{Error, Result, Store};
use crate::{
    audit::{AuditEntry, AuditEvent},
    journal::{MoveId, MoveRecord, MoveStep},
};

const REASON_MOVE: i64 = 0;
const REASON_SPLIT: i64 = 1;

/// The router's own SQLite file.
///
/// Every write is one transaction and is on disk when it returns
/// (`synchronous = FULL`), because the router writes a schema version before it
/// sends it. Opening a file that is not a SQLite database, or whose schemas
/// cannot be read, is an error: the router never starts from a store it cannot trust.
#[derive(Debug)]
pub struct SqliteStore {
    connection: Connection,
}

impl SqliteStore {
    /// Opens the file, creating it and its tables if there are none.
    pub fn open(path: &Path) -> Result<Self> {
        Self::set_up(Connection::open(path)?)
    }

    /// A store that lives as long as this value, for tests.
    pub fn open_in_memory() -> Result<Self> {
        Self::set_up(Connection::open_in_memory()?)
    }

    fn set_up(connection: Connection) -> Result<Self> {
        connection.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = FULL;
             CREATE TABLE IF NOT EXISTS schemas (
                 version INTEGER PRIMARY KEY,
                 bytes BLOB NOT NULL
             );
             CREATE TABLE IF NOT EXISTS moves (
                 id INTEGER PRIMARY KEY,
                 lock_id INTEGER NOT NULL,
                 first_cell INTEGER NOT NULL,
                 last_cell INTEGER NOT NULL,
                 reason INTEGER NOT NULL,
                 step INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS audit (
                 seq INTEGER PRIMARY KEY AUTOINCREMENT,
                 at_ms INTEGER NOT NULL,
                 kind INTEGER NOT NULL,
                 first INTEGER NOT NULL,
                 second INTEGER NOT NULL
             );",
        )?;
        Ok(Self { connection })
    }
}

/// A number that is sorted or looked up by its value, so it has to fit an `i64`.
fn ordered(value: u64) -> Result<i64> {
    i64::try_from(value).map_err(|_| Error::OutOfRange(value))
}

fn from_ordered(value: i64) -> Result<u64> {
    u64::try_from(value).map_err(|_| Error::Corrupt("a stored number is negative"))
}

/// A number that is only kept and read back, so all 64 bits are stored as they are.
fn bits(value: u64) -> i64 {
    i64::from_ne_bytes(value.to_ne_bytes())
}

fn from_bits(value: i64) -> u64 {
    u64::from_ne_bytes(value.to_ne_bytes())
}

fn cell(value: i64) -> Result<Cell> {
    let cell = u32::try_from(value).map_err(|_| Error::Corrupt("a stored cell is out of range"))?;
    Ok(Cell(cell))
}

fn insert_audit(connection: &Connection, entry: AuditEntry) -> Result<()> {
    let (kind, first, second) = entry.event.to_parts();
    connection
        .prepare_cached("INSERT INTO audit (at_ms, kind, first, second) VALUES (?1, ?2, ?3, ?4)")?
        .execute(params![bits(entry.at_ms), kind, bits(first), bits(second)])?;
    Ok(())
}

/// The columns of one `moves` row, before they are checked.
struct RawMove {
    id: i64,
    lock_id: i64,
    first_cell: i64,
    last_cell: i64,
    reason: i64,
    step: i64,
}

impl RawMove {
    fn into_record(self) -> Result<MoveRecord> {
        let first = cell(self.first_cell)?;
        let last = cell(self.last_cell)?;
        let area = match first.cmp(&last) {
            Ordering::Equal => Area::Cell(first),
            Ordering::Less => Area::Cells { first, last },
            Ordering::Greater => {
                return Err(Error::Corrupt("a stored lock ends before it starts"));
            }
        };
        let reason = match self.reason {
            REASON_MOVE => Reason::Move,
            REASON_SPLIT => Reason::Split,
            _ => return Err(Error::Corrupt("a stored lock has an unknown reason")),
        };
        let step = u8::try_from(self.step)
            .ok()
            .and_then(MoveStep::from_code)
            .ok_or(Error::Corrupt("a stored move has an unknown step"))?;
        Ok(MoveRecord {
            id: MoveId(from_ordered(self.id)?),
            lock: Lock {
                id: LockId(from_bits(self.lock_id)),
                area,
                reason,
            },
            step,
        })
    }
}

impl Store for SqliteStore {
    fn latest_schema(&self) -> Result<Option<Schema>> {
        let row: Option<(i64, Vec<u8>)> = self
            .connection
            .query_row(
                "SELECT version, bytes FROM schemas ORDER BY version DESC LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((version, bytes)) = row else {
            return Ok(None);
        };
        let schema = wire::decode_schema(&bytes)?;
        if ordered(schema.version().0)? != version {
            return Err(Error::Corrupt("a schema is filed under another version"));
        }
        Ok(Some(schema))
    }

    fn latest_version(&self) -> Result<Option<Version>> {
        let stored: Option<i64> =
            self.connection
                .query_row("SELECT MAX(version) FROM schemas", [], |row| row.get(0))?;
        stored
            .map(|stored| from_ordered(stored).map(Version))
            .transpose()
    }

    fn put_schema(&mut self, schema: &Schema, at_ms: u64) -> Result<()> {
        let version = ordered(schema.version().0)?;
        let bytes = wire::encode_schema(schema)?;
        let transaction = self.connection.transaction()?;
        let stored: Option<i64> =
            transaction.query_row("SELECT MAX(version) FROM schemas", [], |row| row.get(0))?;
        if let Some(stored) = stored
            && stored >= version
        {
            return Err(Error::NotNewer {
                stored: from_ordered(stored)?,
                got: schema.version().0,
            });
        }
        transaction.execute(
            "INSERT INTO schemas (version, bytes) VALUES (?1, ?2)",
            params![version, bytes],
        )?;
        insert_audit(
            &transaction,
            AuditEntry {
                at_ms,
                event: AuditEvent::Version(schema.version()),
            },
        )?;
        transaction.commit()?;
        Ok(())
    }

    fn put_move(&mut self, record: MoveRecord, at_ms: u64) -> Result<()> {
        let transaction = self.connection.transaction()?;
        let reason = match record.lock.reason {
            Reason::Move => REASON_MOVE,
            Reason::Split => REASON_SPLIT,
        };
        transaction.execute(
            "INSERT OR REPLACE INTO moves (id, lock_id, first_cell, last_cell, reason, step)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                ordered(record.id.0)?,
                bits(record.lock.id.0),
                i64::from(record.lock.area.first().0),
                i64::from(record.lock.area.last().0),
                reason,
                i64::from(record.step.code()),
            ],
        )?;
        insert_audit(
            &transaction,
            AuditEntry {
                at_ms,
                event: AuditEvent::Move {
                    id: record.id,
                    step: record.step,
                },
            },
        )?;
        transaction.commit()?;
        Ok(())
    }

    fn moves(&self) -> Result<Vec<MoveRecord>> {
        let mut statement = self.connection.prepare(
            "SELECT id, lock_id, first_cell, last_cell, reason, step FROM moves ORDER BY id",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(RawMove {
                id: row.get(0)?,
                lock_id: row.get(1)?,
                first_cell: row.get(2)?,
                last_cell: row.get(3)?,
                reason: row.get(4)?,
                step: row.get(5)?,
            })
        })?;
        rows.map(|row| row?.into_record()).collect()
    }

    fn append_audit(&mut self, entries: &[AuditEntry]) -> Result<()> {
        let transaction = self.connection.transaction()?;
        for entry in entries {
            insert_audit(&transaction, *entry)?;
        }
        transaction.commit()?;
        Ok(())
    }

    fn audit(&self) -> Result<Vec<AuditEntry>> {
        let mut statement = self
            .connection
            .prepare("SELECT at_ms, kind, first, second FROM audit ORDER BY seq")?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })?;
        rows.map(|row| {
            let (at_ms, kind, first, second) = row?;
            let event = u8::try_from(kind)
                .ok()
                .and_then(|kind| AuditEvent::from_parts(kind, from_bits(first), from_bits(second)))
                .ok_or(Error::Corrupt("an audit line has an unknown event"))?;
            Ok(AuditEntry {
                at_ms: from_bits(at_ms),
                event,
            })
        })
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::HashMap,
        env, fs,
        path::PathBuf,
        process,
        sync::atomic::{AtomicU32, Ordering as AtomicOrdering},
    };

    use atom_core::{Database, DatabaseId, Range, Route, RouteHash, Version};
    use rusqlite::params;

    use super::*;
    use crate::{
        journal::MoveStep,
        router::{self, Config, Router},
    };

    const CONFIG: Config = Config {
        ttl_ms: 5_000,
        margin_ms: 500,
    };

    /// A database file that is removed with its journal when the test ends.
    struct TempFile(PathBuf);

    impl TempFile {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let number = NEXT.fetch_add(1, AtomicOrdering::Relaxed);
            Self(env::temp_dir().join(format!("atom-router-{}-{number}.db", process::id())))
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

    fn schema(version: u64) -> Schema {
        Schema::new(
            Version(version),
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

    fn lock(id: u64) -> Lock {
        Lock {
            id: LockId(id),
            area: Area::Cells {
                first: Cell(1),
                last: Cell(3),
            },
            reason: Reason::Split,
        }
    }

    #[test]
    fn what_was_written_is_read_back_after_a_reopen() {
        let file = TempFile::new();
        let mut store = SqliteStore::open(&file.0).unwrap();
        store.put_schema(&schema(1), 10).unwrap();
        store.put_schema(&schema(2), 20).unwrap();
        let record = MoveRecord {
            id: MoveId(7),
            lock: lock(u64::MAX),
            step: MoveStep::Locked,
        };
        store.put_move(record, 30).unwrap();
        store
            .append_audit(&[AuditEntry {
                at_ms: u64::MAX,
                event: AuditEvent::Ack {
                    client: crate::ClientId(u64::MAX),
                    version: Version(2),
                },
            }])
            .unwrap();
        drop(store);

        let store = SqliteStore::open(&file.0).unwrap();
        assert_eq!(
            store.latest_schema().unwrap().unwrap().version(),
            Version(2),
            "the newest schema"
        );
        assert_eq!(
            store.moves().unwrap(),
            [record],
            "the move, with a lock id past i64"
        );
        let events: Vec<_> = store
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
                AuditEvent::Move {
                    id: MoveId(7),
                    step: MoveStep::Locked
                },
                AuditEvent::Ack {
                    client: crate::ClientId(u64::MAX),
                    version: Version(2)
                },
            ],
            "the version and the move are logged by the write that stores them"
        );
    }

    #[test]
    fn a_version_that_is_not_above_the_stored_ones_is_refused() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        store.put_schema(&schema(5), 1).unwrap();
        let result = store.put_schema(&schema(5), 2);
        assert!(
            matches!(result, Err(Error::NotNewer { stored: 5, got: 5 })),
            "got {result:?}"
        );
        assert_eq!(store.audit().unwrap().len(), 1, "and it is not logged");
    }

    #[test]
    fn a_router_refuses_to_start_on_a_schema_it_cannot_read() {
        let file = TempFile::new();
        let router =
            Router::init(SqliteStore::open(&file.0).unwrap(), schema(1), CONFIG, 0).unwrap();
        drop(router);
        let connection = Connection::open(&file.0).unwrap();
        connection
            .execute("UPDATE schemas SET bytes = x'0102'", [])
            .unwrap();
        drop(connection);
        let result = Router::open(SqliteStore::open(&file.0).unwrap(), CONFIG, 1);
        assert!(
            matches!(result, Err(router::Error::Store(Error::Schema(_)))),
            "got {result:?}"
        );
    }

    #[test]
    fn a_schema_filed_under_another_version_is_corrupt() {
        let file = TempFile::new();
        let mut store = SqliteStore::open(&file.0).unwrap();
        store.put_schema(&schema(1), 0).unwrap();
        store
            .connection
            .execute("UPDATE schemas SET version = 9", [])
            .unwrap();
        let result = store.latest_schema();
        assert!(matches!(result, Err(Error::Corrupt(_))), "got {result:?}");
    }

    #[test]
    fn a_move_with_an_unknown_step_is_corrupt() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        store
            .put_move(
                MoveRecord {
                    id: MoveId(1),
                    lock: lock(1),
                    step: MoveStep::Copying,
                },
                0,
            )
            .unwrap();
        store
            .connection
            .execute("UPDATE moves SET step = ?1", params![99])
            .unwrap();
        let result = store.moves();
        assert!(matches!(result, Err(Error::Corrupt(_))), "got {result:?}");
    }

    #[test]
    fn a_file_that_is_not_a_database_is_refused() {
        let file = TempFile::new();
        fs::write(
            &file.0,
            "this is not a database file, it is only long enough to look like one".repeat(10),
        )
        .unwrap();
        let result = SqliteStore::open(&file.0);
        assert!(matches!(result, Err(Error::Sqlite(_))), "got {result:?}");
    }
}
