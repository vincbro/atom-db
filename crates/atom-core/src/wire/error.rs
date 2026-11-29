use std::result;

use crate::schema;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the message ends before it is complete")]
    Truncated,
    #[error("{0} is not a message tag")]
    UnknownTag(u8),
    #[error("a frame of {0} bytes is over the limit")]
    FrameTooLong(u32),
    #[error("{0} bytes are left after the message")]
    TrailingBytes(usize),
    #[error("a text is not valid utf-8")]
    InvalidUtf8,
    #[error("{0} is not a lock reason")]
    InvalidReason(u8),
    #[error("{0} is not a present flag")]
    InvalidPresent(u8),
    #[error("the lock area ends before it starts")]
    InvalidArea,
    #[error("{0} entries cannot fit in the bytes that are left")]
    ImplausibleCount(u32),
    #[error("the override for hash {0} is given twice")]
    DuplicateOverride(u64),
    #[error("{0} is not an index on this platform")]
    NotAnIndex(u32),
    #[error("{0} does not fit in 32 bits")]
    TooLarge(usize),
    #[error("the schema is not valid")]
    Schema(#[from] schema::Error),
}

pub type Result<T> = result::Result<T, Error>;
