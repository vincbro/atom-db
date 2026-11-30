use std::{
    collections::{BTreeMap, HashMap},
    convert::Infallible,
    future::{self, Future},
    sync::{Mutex, MutexGuard, PoisonError},
};

use atom_core::{DatabaseId, Range, RouteHash, checksum::Row};

use super::Data;

/// The rows of every database, each under its hash and key.
type Databases = HashMap<DatabaseId, BTreeMap<(u64, u64), u64>>;

/// Databases that live in memory, for tests and for experiments that need no PostgreSQL.
///
/// A row is held under its hash and key, so writing a row again replaces it. The map is
/// all the state there is, so there is no invariant beyond it.
#[derive(Debug, Default)]
pub struct MemoryData {
    databases: Mutex<Databases>,
}

impl MemoryData {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Writes one row to `database`, as an application write would.
    pub fn put(&self, database: DatabaseId, row: Row) {
        self.held()
            .entry(database)
            .or_default()
            .insert((row.hash.0, row.key), row.digest);
    }

    /// Every row `database` holds, in hash order.
    #[must_use]
    pub fn all(&self, database: DatabaseId) -> Vec<Row> {
        self.in_range(
            database,
            Range {
                first: RouteHash(0),
                last: RouteHash(u64::MAX),
            },
        )
    }

    fn in_range(&self, database: DatabaseId, range: Range) -> Vec<Row> {
        self.held().get(&database).map_or_else(Vec::new, |rows| {
            rows.range((range.first.0, 0)..=(range.last.0, u64::MAX))
                .map(|(&(hash, key), &digest)| Row {
                    hash: RouteHash(hash),
                    key,
                    digest,
                })
                .collect()
        })
    }

    fn held(&self) -> MutexGuard<'_, Databases> {
        self.databases
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

impl Data for MemoryData {
    type Error = Infallible;

    fn rows(
        &self,
        database: DatabaseId,
        range: Range,
    ) -> impl Future<Output = Result<Vec<Row>, Infallible>> + Send {
        future::ready(Ok(self.in_range(database, range)))
    }

    fn copy(
        &self,
        _source: DatabaseId,
        target: DatabaseId,
        rows: &[Row],
    ) -> impl Future<Output = Result<(), Infallible>> + Send {
        for row in rows {
            self.put(target, *row);
        }
        future::ready(Ok(()))
    }

    fn delete(
        &self,
        database: DatabaseId,
        rows: &[Row],
    ) -> impl Future<Output = Result<(), Infallible>> + Send {
        if let Some(held) = self.held().get_mut(&database) {
            for row in rows {
                held.remove(&(row.hash.0, row.key));
            }
        }
        future::ready(Ok(()))
    }
}
