//! Random calls on a lock table, checked against a cell-by-cell model.
//!
//! The table's own invariant check runs after every call. On top of that the
//! model keeps one owner per cell, so an overlap that was accepted, or a free
//! area that was refused, shows up as a disagreement.

use std::result;

use proptest::{collection, prelude::*, test_runner::TestCaseError};

use super::*;
use crate::{selector::Selector, strategies};

const MAX_BITS: u8 = 6;
// few ids, so that a held one is asked for again and again
const IDS: u64 = 6;

type Outcome = result::Result<(), TestCaseError>;

#[derive(Clone, Debug)]
enum Operation {
    Acquire {
        id: u64,
        selector: Selector,
        reason: Reason,
    },
    AcquireEmpty {
        id: u64,
    },
    Release {
        id: u64,
    },
}

fn operation() -> impl Strategy<Value = Operation> {
    let reason = prop_oneof![Just(Reason::Move), Just(Reason::Split)];
    prop_oneof![
        4 => (0..IDS, strategies::selector(), reason).prop_map(|(id, selector, reason)| {
            Operation::Acquire { id, selector, reason }
        }),
        1 => (0..IDS).prop_map(|id| Operation::AcquireEmpty { id }),
        3 => (0..IDS).prop_map(|id| Operation::Release { id }),
    ]
}

/// Who holds each cell, and the locks that are held.
struct Model {
    bits: u8,
    owners: Vec<Option<LockId>>,
    held: Vec<Lock>,
}

fn cells_of(area: Area) -> impl Iterator<Item = usize> {
    area.first().0 as usize..=area.last().0 as usize
}

impl Model {
    fn new(bits: u8) -> Self {
        Self {
            bits,
            owners: vec![None; 1 << bits],
            held: Vec::new(),
        }
    }

    fn set_owner(&mut self, area: Area, owner: Option<LockId>) {
        for cell in cells_of(area) {
            self.owners[cell] = owner;
        }
    }
}

fn acquire(
    table: &mut LockTable,
    model: &mut Model,
    id: u64,
    selector: Selector,
    reason: Reason,
) -> Outcome {
    let Some(area) = Area::of(selector, model.bits) else {
        prop_assert!(
            matches!(selector, Selector::Range(range) if range.first > range.last),
            "only a reversed range has no area"
        );
        return Ok(());
    };
    let lock = Lock {
        id: LockId(id),
        area,
        reason,
    };
    let result = table.acquire(lock);
    let blocked = cells_of(area).any(|cell| model.owners[cell].is_some());
    if model.held.iter().any(|held| held.id == lock.id) {
        prop_assert!(
            matches!(result, Err(Error::DuplicateId(found)) if found == lock.id),
            "a held id is refused, whatever the area: {result:?}"
        );
    } else if blocked {
        prop_assert!(
            matches!(result, Err(Error::Overlap(found))
                if model.held.iter().any(|held| held.id == found && held.area.overlaps(area))),
            "an overlap is refused and names a lock that overlaps: {result:?}"
        );
    } else {
        prop_assert!(
            result.is_ok(),
            "a free area with a free id is accepted: {result:?}"
        );
        model.set_owner(area, Some(lock.id));
        model.held.push(lock);
    }
    Ok(())
}

fn release(table: &mut LockTable, model: &mut Model, id: u64) -> Outcome {
    let result = table.release(LockId(id));
    let Some(index) = model.held.iter().position(|held| held.id.0 == id) else {
        prop_assert!(
            matches!(result, Err(Error::UnknownLock(found)) if found.0 == id),
            "an id that is not held is refused: {result:?}"
        );
        return Ok(());
    };
    let lock = model.held.swap_remove(index);
    prop_assert_eq!(result.ok(), Some(lock), "the same lock comes back");
    model.set_owner(lock.area, None);
    Ok(())
}

fn apply(table: &mut LockTable, model: &mut Model, operation: &Operation) -> Outcome {
    match *operation {
        Operation::Acquire {
            id,
            selector,
            reason,
        } => acquire(table, model, id, selector, reason),
        Operation::AcquireEmpty { id } => {
            let area = Area::Cells {
                first: Cell(5),
                last: Cell(4),
            };
            let result = table.acquire(Lock {
                id: LockId(id),
                area,
                reason: Reason::Move,
            });
            prop_assert!(
                matches!(result, Err(Error::EmptyArea)),
                "an empty area is refused before anything else: {result:?}"
            );
            Ok(())
        }
        Operation::Release { id } => release(table, model, id),
    }
}

fn check(table: &LockTable, model: &Model) -> Outcome {
    table.check_invariants();
    prop_assert_eq!(
        table.locks().len(),
        model.held.len(),
        "same number of locks"
    );
    for (index, owner) in (0_u32..).zip(&model.owners) {
        let cell = Cell(index);
        prop_assert_eq!(
            table.holder(cell).map(|held| held.id),
            *owner,
            "holder of cell {} disagrees with the model",
            index
        );
    }
    Ok(())
}

proptest! {
    #[test]
    fn random_calls_keep_the_table_matching_the_model(
        bits in 0..=MAX_BITS,
        operations in collection::vec(operation(), 0..100),
    ) {
        let mut table = LockTable::new();
        let mut model = Model::new(bits);
        for operation in operations {
            apply(&mut table, &mut model, &operation)?;
            check(&table, &model)?;
        }
    }
}
