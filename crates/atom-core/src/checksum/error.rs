use std::result;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the range is empty")]
    EmptyRange,
    #[error("a depth of {0} is above the most a tree has")]
    TooDeep(u8),
    #[error("the two trees cover different ranges or have different depths")]
    Mismatched,
}

pub type Result<T> = result::Result<T, Error>;
