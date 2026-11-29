//! Random holds, releases and writes on a guard, checked against a model.
//!
//! The guard's own invariant check runs after every lock and unlock. The model
//! keeps the locks as a list and the writes in flight as a list of cells, so a write
//! that was let through a held cell, a drain that finished too early and a count
//! that drifted all show up as a disagreement.

use std::{result, time::Duration};

use atom_core::Reason;
use proptest::{collection, prelude::*, test_runner::TestCaseError};
use tokio::{runtime::Builder, time};

use super::*;

const BITS: u8 = 3;
const CELLS: u32 = 1 << BITS;
// few ids, so a held one is asked for again
const IDS: u64 = 4;

type Outcome = result::Result<(), TestCaseError>;

#[derive(Clone, Debug)]
enum Operation {
    Hold { id: u64, first: u32, last: u32 },
    Release { id: u64 },
    Enter { cell: u32 },
    Finish { index: usize },
}

fn operation() -> impl Strategy<Value = Operation> {
    prop_oneof![
        3 => (0..IDS, 0..CELLS + 1, 0..CELLS + 1)
            .prop_map(|(id, first, last)| Operation::Hold { id, first, last }),
        2 => (0..IDS).prop_map(|id| Operation::Release { id }),
        4 => (0..CELLS).prop_map(|cell| Operation::Enter { cell }),
        3 => any::<usize>().prop_map(|index| Operation::Finish { index }),
    ]
}

fn area(first: u32, last: u32) -> Area {
    if first == last {
        Area::Cell(Cell(first))
    } else {
        Area::Cells {
            first: Cell(first),
            last: Cell(last),
        }
    }
}

/// A hash in cell `cell` of the grid.
fn hash_in(cell: u32) -> RouteHash {
    RouteHash(u64::from(cell) << (64 - u32::from(BITS)))
}

fn lock_of(id: u64, first: u32, last: u32) -> Lock {
    Lock {
        id: LockId(id),
        area: area(first, last),
        reason: Reason::Move,
    }
}

async fn run(operations: &[Operation]) -> Outcome {
    let guard = Guard::new(BITS);
    // the model: the locks held, and the cell of every write in flight
    let mut locks: Vec<Lock> = Vec::new();
    let mut tickets: Vec<(u32, Ticket<'_>)> = Vec::new();
    for operation in operations {
        match *operation {
            Operation::Hold { id, first, last } => {
                let lock = lock_of(id, first, last);
                let allowed = first <= last
                    && last < CELLS
                    && locks
                        .iter()
                        .all(|held| held.id != lock.id && !held.area.overlaps(lock.area));
                prop_assert_eq!(
                    guard.hold(lock).is_ok(),
                    allowed,
                    "a hold is refused exactly when it cannot be"
                );
                if allowed {
                    locks.push(lock);
                    let in_flight = tickets
                        .iter()
                        .filter(|(cell, _)| lock.area.contains(Cell(*cell)))
                        .count();
                    let drained = time::timeout(Duration::ZERO, guard.drained(&lock))
                        .await
                        .is_ok();
                    prop_assert_eq!(
                        drained,
                        in_flight == 0,
                        "a drain ends exactly when no write is in flight"
                    );
                }
            }
            Operation::Release { id } => {
                let held = locks.iter().position(|lock| lock.id.0 == id);
                prop_assert_eq!(
                    guard.release(LockId(id)).is_ok(),
                    held.is_some(),
                    "only a held lock is released"
                );
                if let Some(at) = held {
                    locks.swap_remove(at);
                }
            }
            Operation::Enter { cell } => {
                let held = locks.iter().any(|lock| lock.area.contains(Cell(cell)));
                let entered = time::timeout(Duration::ZERO, guard.enter(hash_in(cell))).await;
                prop_assert_eq!(
                    entered.is_ok(),
                    !held,
                    "a write waits exactly when its cell is held"
                );
                if let Ok(ticket) = entered {
                    tickets.push((cell, ticket));
                }
            }
            Operation::Finish { index } => {
                if !tickets.is_empty() {
                    let at = index % tickets.len();
                    drop(tickets.swap_remove(at));
                }
            }
        }
        for cell in 0..CELLS {
            let count = tickets.iter().filter(|(held, _)| *held == cell).count();
            let counted = guard.in_flight(Area::Cell(Cell(cell)));
            prop_assert_eq!(
                usize::try_from(counted).unwrap(),
                count,
                "the count of writes in flight"
            );
            prop_assert_eq!(
                guard.is_held(hash_in(cell)),
                locks.iter().any(|lock| lock.area.contains(Cell(cell))),
                "the held flag"
            );
        }
    }
    Ok(())
}

proptest! {
    #[test]
    fn the_guard_matches_the_model(operations in collection::vec(operation(), 1..60)) {
        let runtime = Builder::new_current_thread().enable_time().build().expect("a runtime starts");
        runtime.block_on(run(&operations))?;
    }
}
