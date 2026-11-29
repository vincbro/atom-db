use std::result;

use atom_core::{Cell, lock};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the lock cannot be held")]
    Lock(#[from] lock::Error),
    #[error("cell {cell} is outside the grid of {cells} cells")]
    OutsideGrid { cell: u32, cells: usize },
}

impl Error {
    pub(super) fn outside(cell: Cell, cells: usize) -> Self {
        Self::OutsideGrid {
            cell: cell.0,
            cells,
        }
    }
}

pub type Result<T> = result::Result<T, Error>;
