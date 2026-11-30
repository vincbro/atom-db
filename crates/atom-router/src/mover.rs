//! The shard move: copy a range to another database, lock it, make the two equal,
//! switch the routing and prune the source.
//!
//! The steps are the design's, minus the repeated convergence rounds (the cut line):
//!
//! 1. Journal the move and copy the range to the target while writes go on.
//! 2. Lock the range on every client and wait for each to confirm that no write of
//!    its own is in flight there.
//! 3. Compare source and target with checksums, copy what differs, compare again.
//!    If they still differ, abort: nothing has moved.
//! 4. Send `Unlock` with the schema that points the range at the target, and wait
//!    until every client has acked it.
//! 5. Delete the range from the source, and journal the move as done.

use std::{
    error::Error as StdError,
    future::Future,
    result,
    time::{Duration, Instant},
};

use atom_core::{
    Area, DatabaseId, Range, Reason, RouteHash, Schema, Selector,
    checksum::{self, Row, Tree},
};
use tokio::time;

use crate::{
    journal::{MoveId, MoveStep},
    server::Server,
    store::Store,
};

mod error;
mod memory;
pub use error::{DataError, Error, Result};
pub use memory::MemoryData;

/// The rows of the databases a range moves between. PostgreSQL would be one
/// implementation, [`MemoryData`] is another.
pub trait Data: Send + Sync {
    type Error: StdError + Send + Sync + 'static;

    /// The rows `database` holds in `range`.
    fn rows(
        &self,
        database: DatabaseId,
        range: Range,
    ) -> impl Future<Output = result::Result<Vec<Row>, Self::Error>> + Send;

    /// Copies `rows`, which `source` holds, to `target`, replacing the ones there with
    /// the same hash and key. A row is only its identity and a digest, so the data
    /// itself is read from `source`.
    fn copy(
        &self,
        source: DatabaseId,
        target: DatabaseId,
        rows: &[Row],
    ) -> impl Future<Output = result::Result<(), Self::Error>> + Send;

    /// Removes `rows` from `database`.
    fn delete(
        &self,
        database: DatabaseId,
        rows: &[Row],
    ) -> impl Future<Output = result::Result<(), Self::Error>> + Send;
}

/// How long a move waits, and how finely it compares.
#[derive(Clone, Copy, Debug)]
pub struct Settings {
    /// How long a client holds the lock without an unlock before it lets go.
    pub lock_timeout_ms: u32,
    /// Buckets in the checksum trees, as a power of two.
    pub depth: u8,
    /// How long to wait for every client to confirm the lock.
    pub confirm_within: Duration,
    /// How long to wait for every client to ack the unlock.
    pub ack_within: Duration,
}

/// What a move did and how long each step took, for the measurements.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Report {
    pub id: MoveId,
    /// The hashes that moved: the range asked for, rounded outward to whole cells.
    pub moved: Range,
    /// Rows copied while writes went on.
    pub copied: usize,
    /// Rows the lock-time comparison had to copy or delete again.
    pub corrected: usize,
    pub copy: Duration,
    pub confirm: Duration,
    pub compare: Duration,
    /// From the `Lock` being sent to the `Unlock` being sent: how long writes to the range waited.
    pub locked: Duration,
    pub acked: Duration,
    pub prune: Duration,
}

/// What the steps before the unlock measured, and the unlock's send time to wait from.
#[derive(Clone, Copy, Debug)]
struct Switched {
    sent: Instant,
    copied: usize,
    corrected: usize,
    copy: Duration,
    confirm: Duration,
    compare: Duration,
    locked: Duration,
}

/// Runs moves against a server and the data behind it.
#[derive(Debug)]
pub struct Mover<'run, S: Store, D: Data> {
    server: &'run Server<S>,
    data: &'run D,
    settings: Settings,
}

impl<'run, S: Store + Send + 'static, D: Data> Mover<'run, S, D> {
    #[must_use]
    pub fn new(server: &'run Server<S>, data: &'run D, settings: Settings) -> Self {
        Self {
            server,
            data,
            settings,
        }
    }

    /// Moves `range` from `source` to `target`. The range is rounded outward to whole
    /// lock cells, and `source` must own all of it.
    pub async fn split(
        &self,
        range: Range,
        source: DatabaseId,
        target: DatabaseId,
    ) -> Result<Report> {
        let schema = self.server.schema();
        let area =
            Area::of(Selector::Range(range), schema.lock_bits()).ok_or(Error::NotOwned(source))?;
        let moved = area.hash_range(schema.lock_bits());
        owns(&schema, source, moved)?;

        let record = self.server.begin_move(area, Reason::Split)?;
        let id = record.id;
        let switched = match self.switch(id, moved, source, target).await {
            Ok(switched) => switched,
            Err(error) => {
                self.abort(id, moved, target).await;
                return Err(error);
            }
        };
        // from here the routing names the target, which holds the only complete copy,
        // so a failure is returned as it is and nothing is cleaned up
        self.finish(id, moved, source, &switched).await
    }

    /// Everything up to the unlock being sent. Any failure here leaves the routing on
    /// the source, so the move can be aborted.
    async fn switch(
        &self,
        id: MoveId,
        moved: Range,
        source: DatabaseId,
        target: DatabaseId,
    ) -> Result<Switched> {
        let started = Instant::now();
        let baseline = self.rows(source, moved).await?;
        self.copy(source, target, &baseline).await?;
        let copy = started.elapsed();

        let locked_at = Instant::now();
        self.server.lock(id, self.settings.lock_timeout_ms)?;
        let confirm = time::timeout(self.settings.confirm_within, self.server.wait_confirmed(id))
            .await
            .map_err(|_| Error::NotConfirmed(id))?;

        let compare_at = Instant::now();
        let corrected = self.converge(id, moved, source, target).await?;
        let compare = compare_at.elapsed();

        let next = self.server.version().0 + 1;
        let schema = self
            .server
            .schema()
            .assign(moved, target, atom_core::Version(next))?;
        let sent = self.server.unlock(id, schema)?;
        Ok(Switched {
            sent,
            copied: baseline.len(),
            corrected,
            copy,
            confirm,
            compare,
            locked: locked_at.elapsed(),
        })
    }

    /// Waits for every client to ack the unlock, then removes the range from the source.
    async fn finish(
        &self,
        id: MoveId,
        moved: Range,
        source: DatabaseId,
        switched: &Switched,
    ) -> Result<Report> {
        let acked = time::timeout(
            self.settings.ack_within,
            self.server.wait_until_acked(switched.sent),
        )
        .await
        .map_err(|_| Error::NotAcked(id))?;

        let prune_at = Instant::now();
        let leaving = self.rows(source, moved).await?;
        self.data.delete(source, &leaving).await.map_err(boxed)?;
        self.server.advance_move(id, MoveStep::Done)?;
        Ok(Report {
            id,
            moved,
            copied: switched.copied,
            corrected: switched.corrected,
            copy: switched.copy,
            confirm: switched.confirm,
            compare: switched.compare,
            locked: switched.locked,
            acked,
            prune: prune_at.elapsed(),
        })
    }

    /// Makes the target equal to the source while the range is locked, and checks it:
    /// compare, copy what differs, compare again. Returns how many rows it had to correct.
    async fn converge(
        &self,
        id: MoveId,
        moved: Range,
        source: DatabaseId,
        target: DatabaseId,
    ) -> Result<usize> {
        let (from, to) = self.trees(moved, source, target).await?;
        let mut corrected = 0;
        if from.differing(&to)?.is_empty() {
            return Ok(corrected);
        }
        let held = self.rows(source, moved).await?;
        let there = self.rows(target, moved).await?;
        let diff = checksum::diff_rows(&held, &there);
        corrected += diff.to_copy.len() + diff.to_delete.len();
        self.copy(source, target, &diff.to_copy).await?;
        self.data
            .delete(target, &diff.to_delete)
            .await
            .map_err(boxed)?;

        let (from, to) = self.trees(moved, source, target).await?;
        if from.differing(&to)?.is_empty() {
            Ok(corrected)
        } else {
            Err(Error::StillDiffers(id))
        }
    }

    async fn trees(
        &self,
        moved: Range,
        source: DatabaseId,
        target: DatabaseId,
    ) -> Result<(Tree, Tree)> {
        let depth = self.settings.depth;
        let from = Tree::build(moved, depth, self.rows(source, moved).await?)?;
        let to = Tree::build(moved, depth, self.rows(target, moved).await?)?;
        Ok((from, to))
    }

    async fn rows(&self, database: DatabaseId, range: Range) -> Result<Vec<Row>> {
        self.data.rows(database, range).await.map_err(boxed)
    }

    async fn copy(&self, source: DatabaseId, target: DatabaseId, rows: &[Row]) -> Result<()> {
        self.data.copy(source, target, rows).await.map_err(boxed)
    }

    /// Gives up on a move whose unlock was not sent: the journal says aborted and the
    /// copy on the target is removed. Best effort, since the move already failed.
    async fn abort(&self, id: MoveId, moved: Range, target: DatabaseId) {
        drop(self.server.advance_move(id, MoveStep::Aborted));
        if let Ok(copied) = self.data.rows(target, moved).await {
            drop(self.data.delete(target, &copied).await);
        }
    }
}

/// Whether `source` owns every hash of `range`, by route and with no override inside it.
fn owns(schema: &Schema, source: DatabaseId, range: Range) -> Result<()> {
    let routes_agree = schema
        .routes()
        .iter()
        .filter(|route| route.range.first <= range.last && range.first <= route.range.last)
        .all(|route| route.database == source);
    let overridden = schema
        .overrides()
        .keys()
        .any(|hash: &RouteHash| range.contains(*hash));
    if routes_agree && !overridden {
        Ok(())
    } else {
        Err(Error::NotOwned(source))
    }
}

fn boxed(error: impl StdError + Send + Sync + 'static) -> Error {
    Error::Data(Box::new(error))
}
