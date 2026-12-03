use std::{
    pin::pin,
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::Duration,
};

use atom_core::{Area, Cell, Lock, LockId, LockTable, RouteHash, schema::MAX_LOCK_BITS};
use tokio::{sync::Notify, time};

mod error;
#[cfg(test)]
mod fuzz;
pub use error::{Error, Result};

/// Past this many cells the invariant check, which visits every cell, is skipped.
const CHECK_LIMIT: usize = 4096;

/// How long a drain waits before it looks again, in case a wakeup was missed.
const RECHECK: Duration = Duration::from_millis(50);

/// The position of a cell in the grid, past the end for a number that does not fit.
fn index(cell: Cell) -> usize {
    usize::try_from(cell.0).unwrap_or(usize::MAX)
}

/// What the guard knows of one cell of the lock grid.
#[derive(Debug, Default)]
struct CellState {
    held: AtomicBool,
    in_flight: AtomicU32,
}

/// The range locks of one client, and the count of writes in flight per cell.
///
/// A write counts itself in flight for its cell first and checks the held flag
/// second. A lock sets the flag first and waits for the count to reach zero second.
/// Everything is sequentially consistent: with a weaker order a write could count
/// itself after the drain looked and still see the flag clear, and slip past the
/// lock. A write that finds its cell held takes its count back and waits for the
/// unlock, and the caller looks up the route only after it has the ticket, so the
/// write lands on the owner the unlock named. Reads never come here.
///
/// Invariants, which hold after every lock and unlock and which a debug build checks:
/// - A cell's held flag is set exactly when a lock in the table covers it.
/// - The table's own rules: no empty area, no overlap, no id held twice.
/// - Every held lock lies inside the grid.
#[derive(Debug)]
pub struct Guard {
    lock_bits: u8,
    cells: Box<[CellState]>,
    table: Mutex<LockTable>,
    /// Writes that found their cell held, since the count was last taken.
    waited: AtomicU32,
    changed: Notify,
}

/// A write that is allowed to go on, counted in flight until it is dropped.
#[derive(Debug)]
pub struct Ticket<'guard> {
    guard: &'guard Guard,
    cell: usize,
}

impl Guard {
    /// A guard for the grid of `2^lock_bits` cells, with nothing locked.
    ///
    /// # Panics
    ///
    /// If `lock_bits` is above [`MAX_LOCK_BITS`], the most a schema allows.
    #[must_use]
    pub fn new(lock_bits: u8) -> Self {
        assert!(
            lock_bits <= MAX_LOCK_BITS,
            "a schema has at most {MAX_LOCK_BITS} lock bits, so the grid is smaller than 2^17 cells"
        );
        let cells = 1_usize << lock_bits;
        Self {
            lock_bits,
            cells: (0..cells).map(|_| CellState::default()).collect(),
            table: Mutex::new(LockTable::new()),
            waited: AtomicU32::new(0),
            changed: Notify::new(),
        }
    }

    /// Waits until the cell of `hash` is not held, and counts a write in flight in it.
    ///
    /// Hot path: with no lock in the way it is one increment and one load.
    pub async fn enter(&self, hash: RouteHash) -> Ticket<'_> {
        let cell = index(Cell::of(hash, self.lock_bits));
        let state = &self.cells[cell];
        let mut counted = false;
        loop {
            state.in_flight.fetch_add(1, Ordering::SeqCst);
            if !state.held.load(Ordering::SeqCst) {
                return Ticket { guard: self, cell };
            }
            self.leave(cell);
            if !counted {
                counted = true;
                self.waited.fetch_add(1, Ordering::Relaxed);
            }
            let mut changed = pin!(self.changed.notified());
            changed.as_mut().enable();
            // the unlock may have come between the check above and the wait
            if state.held.load(Ordering::SeqCst) {
                changed.await;
            }
        }
    }

    /// Holds `lock`: new writes to its cells wait from now on. A write already in
    /// flight is not stopped, [`Guard::drained`] waits for it.
    pub fn hold(&self, lock: Lock) -> Result<()> {
        let mut table = self.table();
        let last = index(lock.area.last());
        if last >= self.cells.len() {
            return Err(Error::outside(lock.area.last(), self.cells.len()));
        }
        table.acquire(lock)?;
        for state in self.span(lock.area) {
            state.held.store(true, Ordering::SeqCst);
        }
        self.check_invariants(&table);
        Ok(())
    }

    /// Waits until no write is in flight in the area of `lock`.
    pub async fn drained(&self, lock: &Lock) {
        loop {
            let mut changed = pin!(self.changed.notified());
            changed.as_mut().enable();
            if self.in_flight(lock.area) == 0 {
                return;
            }
            // a missed wakeup costs one pause, not a hang
            drop(time::timeout(RECHECK, changed).await);
        }
    }

    /// Lets go of lock `id`: the writes that waited for it go on. Fails if `id` is
    /// not held.
    pub fn release(&self, id: LockId) -> Result<Lock> {
        let mut table = self.table();
        let lock = table.release(id)?;
        for state in self.span(lock.area) {
            state.held.store(false, Ordering::SeqCst);
        }
        self.check_invariants(&table);
        drop(table);
        self.changed.notify_waiters();
        Ok(lock)
    }

    /// How many writes have had to wait at a lock since the last call, each counted
    /// once. With two locks held at a time the count is for both.
    pub fn take_waited(&self) -> u32 {
        self.waited.swap(0, Ordering::Relaxed)
    }

    /// Whether any lock covers the cell of `hash`.
    #[must_use]
    pub fn is_held(&self, hash: RouteHash) -> bool {
        let cell = index(Cell::of(hash, self.lock_bits));
        self.cells[cell].held.load(Ordering::SeqCst)
    }

    /// The locks held now.
    #[must_use]
    pub fn locks(&self) -> Vec<Lock> {
        self.table().locks().to_vec()
    }

    /// How many writes are in flight in `area`.
    #[must_use]
    pub fn in_flight(&self, area: Area) -> u32 {
        self.span(area)
            .map(|state| state.in_flight.load(Ordering::SeqCst))
            .sum()
    }

    /// The cells of `area` that lie inside the grid.
    fn span(&self, area: Area) -> impl Iterator<Item = &CellState> {
        let first = index(area.first());
        let last = index(area.last());
        self.cells
            .get(first..=last.min(self.cells.len().saturating_sub(1)))
            .unwrap_or_default()
            .iter()
    }

    fn leave(&self, cell: usize) {
        self.cells[cell].in_flight.fetch_sub(1, Ordering::SeqCst);
        // a drain may be waiting for this write, and only a held cell has one
        if self.cells[cell].held.load(Ordering::SeqCst) {
            self.changed.notify_waiters();
        }
    }

    fn table(&self) -> MutexGuard<'_, LockTable> {
        // the table is checked after every change, so a panic elsewhere left it whole
        self.table.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Does nothing in a release build, and nothing for a grid past [`CHECK_LIMIT`] cells.
    fn check_invariants(&self, table: &LockTable) {
        if !cfg!(debug_assertions) || self.cells.len() > CHECK_LIMIT {
            return;
        }
        for (index, state) in self.cells.iter().enumerate() {
            let cell = Cell(u32::try_from(index).expect("a grid of at most 2^16 cells"));
            assert_eq!(
                state.held.load(Ordering::SeqCst),
                table.holder(cell).is_some(),
                "a cell is held exactly when a lock covers it"
            );
        }
        assert!(
            table
                .locks()
                .iter()
                .all(|lock| index(lock.area.last()) < self.cells.len()),
            "a held lock lies inside the grid"
        );
    }
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        self.guard.leave(self.cell);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, atomic::AtomicBool};

    use atom_core::Reason;
    use tokio::task;

    use super::*;

    const CELL: u32 = 1;

    fn hash() -> RouteHash {
        RouteHash(u64::from(CELL) << 60)
    }

    fn lock(id: u64) -> Lock {
        Lock {
            id: LockId(id),
            area: Area::Cell(Cell(CELL)),
            reason: Reason::Move,
        }
    }

    #[test]
    fn a_lock_outside_the_grid_is_refused() {
        let guard = Guard::new(2);
        let outside = Lock {
            id: LockId(1),
            area: Area::Cells {
                first: Cell(2),
                last: Cell(4),
            },
            reason: Reason::Move,
        };
        assert!(
            matches!(
                guard.hold(outside),
                Err(Error::OutsideGrid { cell: 4, cells: 4 })
            ),
            "cell 4 is not in a grid of 4"
        );
        assert!(guard.locks().is_empty(), "and nothing was held");
    }

    /// One writer: enters, is inside for a moment, leaves, until told to stop.
    async fn write_until(guard: Arc<Guard>, inside: Arc<AtomicU32>, done: Arc<AtomicBool>) {
        while !done.load(Ordering::SeqCst) {
            let ticket = guard.enter(hash()).await;
            inside.fetch_add(1, Ordering::SeqCst);
            task::yield_now().await;
            inside.fetch_sub(1, Ordering::SeqCst);
            drop(ticket);
        }
    }

    /// Looks several times, with other tasks running between the looks, for a write inside.
    async fn assert_nobody_inside(inside: &AtomicU32) {
        for _ in 0..10 {
            assert_eq!(
                inside.load(Ordering::SeqCst),
                0,
                "a write is inside a lock that has drained"
            );
            task::yield_now().await;
        }
    }

    /// Writers and locks race. No write may be inside while a lock is held and drained.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn no_write_slips_past_a_drained_lock() {
        let guard = Arc::new(Guard::new(4));
        let inside = Arc::new(AtomicU32::new(0));
        let done = Arc::new(AtomicBool::new(false));
        let writers: Vec<_> = (0..4)
            .map(|_| {
                let writer =
                    write_until(Arc::clone(&guard), Arc::clone(&inside), Arc::clone(&done));
                tokio::spawn(writer)
            })
            .collect();
        for round in 0..300 {
            guard
                .hold(lock(round))
                .expect("the cell is free between rounds");
            guard.drained(&lock(round)).await;
            assert_nobody_inside(&inside).await;
            guard.release(LockId(round)).expect("the lock is held");
        }
        done.store(true, Ordering::SeqCst);
        for writer in writers {
            writer.await.expect("a writer does not panic");
        }
    }
}
