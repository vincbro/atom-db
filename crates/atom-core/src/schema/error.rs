use std::result;

use crate::database::DatabaseId;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("route {0} is empty")]
    EmptyRoute(usize),
    #[error("route {0} does not start where the route before it ends")]
    NotContiguous(usize),
    #[error("the routes do not cover the whole hash space")]
    IncompleteCoverage,
    #[error("route {0} points at the same database as the route before it")]
    UnmergedRoute(usize),
    #[error("{0} lock bits is outside 1 to 16")]
    InvalidLockBits(u8),
    #[error("the range is empty")]
    EmptyRange,
    #[error("database {0} is not registered")]
    UnknownDatabase(DatabaseId),
    #[error("database {0} is still used by a route or an override")]
    DatabaseInUse(DatabaseId),
}

pub type Result<T> = result::Result<T, Error>;
