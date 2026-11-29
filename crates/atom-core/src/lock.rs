use std::fmt::{self, Display, Formatter};

use crate::{
    hash::RouteHash,
    selector::{Range, Selector},
};

mod error;
#[cfg(test)]
mod fuzz;
pub use error::{Error, Result};

/// Past this many locks the invariant check, which compares every pair, is skipped.
const CHECK_LIMIT: usize = 256;

/// One piece of the hash space when it is cut in `2^lock_bits` equal parts: the
/// grid a lock is placed on. The cell of a hash is its top `lock_bits` bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Cell(pub u32);

impl Cell {
    /// The cell that holds `hash`. With 0 bits the whole hash space is one cell.
    ///
    /// # Panics
    ///
    /// If `lock_bits` is above 32, since a cell number then no longer fits.
    #[must_use]
    pub fn of(hash: RouteHash, lock_bits: u8) -> Self {
        assert!(
            lock_bits <= 32,
            "a cell number is a u32, so a grid has at most 32 lock bits"
        );
        if lock_bits == 0 {
            // shifting a u64 by 64 is not defined, and the single cell is 0
            return Self(0);
        }
        let top = hash.0 >> (64 - u32::from(lock_bits));
        Self(u32::try_from(top).expect("at most 32 top bits of a u64 fit in a u32"))
    }
}

/// What a lock holds: one cell, or the cells from `first` to `last`, both included.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Area {
    Cell(Cell),
    Cells { first: Cell, last: Cell },
}

impl Area {
    /// The cells a selector touches. A range is rounded outward to whole cells,
    /// so the lock may hold a little more than asked, never less. `None` for an
    /// empty range.
    #[must_use]
    pub fn of(selector: Selector, lock_bits: u8) -> Option<Self> {
        match selector {
            Selector::Customer(hash) => Some(Self::Cell(Cell::of(hash, lock_bits))),
            Selector::Range(range) if range.first > range.last => None,
            Selector::Range(range) => {
                let first = Cell::of(range.first, lock_bits);
                let last = Cell::of(range.last, lock_bits);
                Some(if first == last {
                    Self::Cell(first)
                } else {
                    Self::Cells { first, last }
                })
            }
        }
    }

    #[must_use]
    pub fn first(self) -> Cell {
        match self {
            Self::Cell(cell) => cell,
            Self::Cells { first, .. } => first,
        }
    }

    #[must_use]
    pub fn last(self) -> Cell {
        match self {
            Self::Cell(cell) => cell,
            Self::Cells { last, .. } => last,
        }
    }

    /// The hashes the cells of this area hold, from the first hash of its first cell
    /// to the last hash of its last, on a grid of `lock_bits` bits.
    ///
    /// # Panics
    ///
    /// When a cell of the area lies outside the grid.
    #[must_use]
    pub fn hash_range(self, lock_bits: u8) -> Range {
        let shift = 64 - u32::from(lock_bits.clamp(1, 32));
        let first = u128::from(self.first().0) << shift;
        let after = (u128::from(self.last().0) + 1) << shift;
        let hash = |value: u128| {
            RouteHash(u64::try_from(value).expect("a cell edge of at most 32 bits fits 64 bits"))
        };
        Range {
            first: hash(first),
            last: hash(after - 1),
        }
    }

    #[must_use]
    pub fn contains(self, cell: Cell) -> bool {
        self.first() <= cell && cell <= self.last()
    }

    #[must_use]
    pub fn overlaps(self, other: Self) -> bool {
        self.first() <= other.last() && other.first() <= self.last()
    }

    fn is_empty(self) -> bool {
        self.first() > self.last()
    }
}

/// Why an area is locked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Move,
    Split,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LockId(pub u64);

impl Display for LockId {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

/// What is locked, why, and the id its holder releases it with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lock {
    pub id: LockId,
    pub area: Area,
    pub reason: Reason,
}

/// The locks that are held now. No two of them hold the same cell, and no two
/// share an id. A lock that would overlap is refused and not queued, since a
/// queued lock would wait on data that is moving.
///
/// The table is not part of the schema: a lock has no version, and a timeout
/// undoes it.
#[derive(Clone, Debug, Default)]
pub struct LockTable {
    locks: Vec<Lock>,
}

impl LockTable {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Holds `lock`, unless its area is empty, it overlaps a held lock or its id is held.
    pub fn acquire(&mut self, lock: Lock) -> Result<()> {
        let result = self.try_acquire(lock);
        self.check_invariants();
        result
    }

    fn try_acquire(&mut self, lock: Lock) -> Result<()> {
        if lock.area.is_empty() {
            return Err(Error::EmptyArea);
        }
        if self.locks.iter().any(|held| held.id == lock.id) {
            return Err(Error::DuplicateId(lock.id));
        }
        if let Some(held) = self.locks.iter().find(|held| held.area.overlaps(lock.area)) {
            return Err(Error::Overlap(held.id));
        }
        self.locks.push(lock);
        Ok(())
    }

    /// Lets go of a lock and returns it.
    pub fn release(&mut self, id: LockId) -> Result<Lock> {
        let result = self.try_release(id);
        self.check_invariants();
        result
    }

    fn try_release(&mut self, id: LockId) -> Result<Lock> {
        let index = self
            .locks
            .iter()
            .position(|held| held.id == id)
            .ok_or(Error::UnknownLock(id))?;
        Ok(self.locks.swap_remove(index))
    }

    /// The lock that holds this cell, if any.
    #[must_use]
    pub fn holder(&self, cell: Cell) -> Option<&Lock> {
        self.locks.iter().find(|held| held.area.contains(cell))
    }

    #[must_use]
    pub fn locks(&self) -> &[Lock] {
        &self.locks
    }

    /// Checks that the locks are non-empty, disjoint and have distinct ids. Debug builds only,
    /// and not for more than [`CHECK_LIMIT`] locks, since it compares every pair.
    fn check_invariants(&self) {
        if !cfg!(debug_assertions) || self.locks.len() > CHECK_LIMIT {
            return;
        }
        assert!(
            self.locks.iter().all(|lock| !lock.area.is_empty()),
            "a held lock is never empty"
        );
        for (index, lock) in self.locks.iter().enumerate() {
            let others = &self.locks[index + 1..];
            assert!(
                others.iter().all(|other| lock.id != other.id),
                "ids are distinct"
            );
            assert!(
                others.iter().all(|other| !lock.area.overlaps(other.area)),
                "held locks are disjoint"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cells(first: u32, last: u32) -> Area {
        Area::Cells {
            first: Cell(first),
            last: Cell(last),
        }
    }

    #[test]
    fn an_area_covers_the_hashes_of_its_cells() {
        let upper = Area::Cells {
            first: Cell(8),
            last: Cell(15),
        };
        assert_eq!(
            upper.hash_range(4),
            Range {
                first: RouteHash(1 << 63),
                last: RouteHash(u64::MAX),
            },
            "the top half of 16 cells, up to the last hash"
        );
        let one = Area::Cell(Cell(1)).hash_range(4);
        assert_eq!(one.first, RouteHash(1 << 60), "first hash of cell 1");
        assert_eq!(one.last, RouteHash((2 << 60) - 1), "last hash of cell 1");
        for hash in [one.first, one.last] {
            assert_eq!(Cell::of(hash, 4), Cell(1), "both ends are in the cell");
        }
    }

    fn lock(id: u64, area: Area) -> Lock {
        Lock {
            id: LockId(id),
            area,
            reason: Reason::Move,
        }
    }

    #[test]
    fn cell_is_the_top_bits_of_the_hash() {
        assert_eq!(Cell::of(RouteHash(0), 10), Cell(0), "lowest hash");
        assert_eq!(
            Cell::of(RouteHash(u64::MAX), 10),
            Cell(1023),
            "highest hash"
        );
        assert_eq!(
            Cell::of(RouteHash(0x8000_0000_0000_0000), 1),
            Cell(1),
            "upper half with one bit"
        );
        assert_eq!(
            Cell::of(RouteHash(u64::MAX), 0),
            Cell(0),
            "no bits is one cell"
        );
    }

    #[test]
    fn cell_at_the_widest_and_narrowest_grids() {
        assert_eq!(
            Cell::of(RouteHash(u64::MAX), 32),
            Cell(u32::MAX),
            "32 bits is the widest grid"
        );
        assert_eq!(
            Cell::of(RouteHash(u64::MAX), 16),
            Cell(0xffff),
            "the sixteen bits of the largest schema"
        );
        assert_eq!(Cell::of(RouteHash(7), 32), Cell(0), "low bits are dropped");
    }

    #[test]
    #[should_panic(expected = "at most 32 lock bits")]
    fn cell_with_more_than_32_bits_panics() {
        let _ = Cell::of(RouteHash(0), 33);
    }

    #[test]
    fn customer_locks_one_cell() {
        let area = Area::of(Selector::Customer(RouteHash(u64::MAX)), 4);
        assert_eq!(area, Some(Area::Cell(Cell(15))), "the top cell");
    }

    #[test]
    fn range_is_rounded_outward_to_whole_cells() {
        let cell = 1_u64 << 60;
        let range = Range {
            first: RouteHash(cell + 1),
            last: RouteHash(3 * cell + 5),
        };
        assert_eq!(
            Area::of(Selector::Range(range), 4),
            Some(cells(1, 3)),
            "both partial cells are included"
        );
    }

    #[test]
    fn range_inside_one_cell_is_that_cell() {
        let range = Range {
            first: RouteHash(5),
            last: RouteHash(9),
        };
        assert_eq!(
            Area::of(Selector::Range(range), 4),
            Some(Area::Cell(Cell(0))),
            "one cell, not a span"
        );
    }

    #[test]
    fn empty_range_has_no_area() {
        let range = Range {
            first: RouteHash(9),
            last: RouteHash(5),
        };
        assert_eq!(Area::of(Selector::Range(range), 4), None, "nothing to lock");
    }

    #[test]
    fn areas_overlap_when_they_share_a_cell() {
        assert!(cells(0, 3).overlaps(cells(3, 5)), "they share cell 3");
        assert!(!cells(0, 3).overlaps(cells(4, 5)), "4 is next to 3");
        assert!(Area::Cell(Cell(2)).overlaps(cells(0, 3)), "inside");
    }

    #[test]
    fn overlapping_lock_is_refused_not_queued() {
        let mut table = LockTable::new();
        table.acquire(lock(1, cells(0, 3))).unwrap();
        let result = table.acquire(lock(2, cells(3, 5)));
        assert!(
            matches!(result, Err(Error::Overlap(LockId(1)))),
            "cell 3 is held by lock 1"
        );
        assert_eq!(table.locks().len(), 1, "the refused lock is not kept");
    }

    #[test]
    fn disjoint_locks_are_held_together() {
        let mut table = LockTable::new();
        table.acquire(lock(1, cells(0, 3))).unwrap();
        table.acquire(lock(2, Area::Cell(Cell(4)))).unwrap();
        assert_eq!(table.locks().len(), 2, "both held");
    }

    #[test]
    fn id_in_use_is_refused() {
        let mut table = LockTable::new();
        table.acquire(lock(1, Area::Cell(Cell(0)))).unwrap();
        let result = table.acquire(lock(1, Area::Cell(Cell(9))));
        assert!(
            matches!(result, Err(Error::DuplicateId(LockId(1)))),
            "the id is taken"
        );
    }

    #[test]
    fn empty_area_is_refused() {
        let result = LockTable::new().acquire(lock(1, cells(5, 4)));
        assert!(
            matches!(result, Err(Error::EmptyArea)),
            "first is above last"
        );
    }

    #[test]
    fn released_cells_can_be_locked_again() {
        let mut table = LockTable::new();
        table.acquire(lock(1, cells(0, 3))).unwrap();
        let released = table.release(LockId(1)).unwrap();
        assert_eq!(released.area, cells(0, 3), "the lock comes back");
        table.acquire(lock(2, cells(0, 3))).unwrap();
        assert_eq!(
            table.holder(Cell(2)).map(|held| held.id),
            Some(LockId(2)),
            "the new lock holds the cell"
        );
    }

    #[test]
    fn releasing_a_lock_that_is_not_held_fails() {
        let result = LockTable::new().release(LockId(7));
        assert!(
            matches!(result, Err(Error::UnknownLock(LockId(7)))),
            "nothing to release"
        );
    }

    #[test]
    fn holder_of_a_free_cell_is_none() {
        let mut table = LockTable::new();
        table.acquire(lock(1, cells(0, 3))).unwrap();
        assert!(table.holder(Cell(4)).is_none(), "cell 4 is free");
    }
}
