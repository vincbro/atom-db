use std::{error, result};

use atom_core::{DatabaseId, checksum, schema};

use crate::{journal::MoveId, router, server};

/// What a database the data lives in can fail with, boxed so each implementation keeps its own.
pub type DataError = Box<dyn error::Error + Send + Sync>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the router refused the move")]
    Router(#[from] router::Error),
    #[error("the server refused the move")]
    Server(#[from] server::Error),
    #[error("the checksums could not be built")]
    Checksum(#[from] checksum::Error),
    #[error("the new schema is not valid")]
    Schema(#[from] schema::Error),
    #[error("the data could not be read or written")]
    Data(#[source] DataError),
    #[error("database {0} does not hold all of the range, or the range has overrides")]
    NotOwned(DatabaseId),
    #[error("move {0} was not confirmed by every client in time")]
    NotConfirmed(MoveId),
    #[error("move {0} took longer than the lock timeout to compare, so it was aborted")]
    LockLapsed(MoveId),
    #[error("move {0} still differs after the lock, so it was aborted")]
    StillDiffers(MoveId),
    #[error(
        "move {0} was unlocked but not every client acked it in time, so the source keeps its rows"
    )]
    NotAcked(MoveId),
}

pub type Result<T> = result::Result<T, Error>;
