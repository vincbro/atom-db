use std::result;

use atom_core::wire;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the database file could not be used")]
    Sqlite(#[from] rusqlite::Error),
    #[error("a schema could not be encoded or decoded")]
    Schema(#[from] wire::Error),
    #[error("the store is corrupt: {0}")]
    Corrupt(&'static str),
    #[error("version {got} is not above the stored version {stored}")]
    NotNewer { stored: u64, got: u64 },
    #[error("{0} is too large to be stored")]
    OutOfRange(u64),
}

pub type Result<T> = result::Result<T, Error>;
