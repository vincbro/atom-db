use std::{io, result};

use atom_core::wire;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the connection to the router failed")]
    Io(#[from] io::Error),
    #[error("the router sent bytes that are not a message")]
    Wire(#[from] wire::Error),
    #[error("the router closed the connection")]
    Closed,
    #[error("the router sent a message that was not the answer")]
    Unexpected,
    #[error("the lease has run out and the router has not been heard from")]
    LeaseExpired,
    #[error("a pull client needs at least one connection")]
    NoConnections,
}

pub type Result<T> = result::Result<T, Error>;
