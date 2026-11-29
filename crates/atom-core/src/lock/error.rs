use std::result;

use super::LockId;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the area is empty")]
    EmptyArea,
    #[error("the area overlaps lock {0}")]
    Overlap(LockId),
    #[error("lock {0} is already held")]
    DuplicateId(LockId),
    #[error("lock {0} is not held")]
    UnknownLock(LockId),
}

pub type Result<T> = result::Result<T, Error>;
