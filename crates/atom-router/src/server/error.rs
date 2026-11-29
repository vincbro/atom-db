use std::{io, result};

use atom_core::wire;

use crate::router;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the connection failed")]
    Io(#[from] io::Error),
    #[error("a client sent bytes that are not a message")]
    Wire(#[from] wire::Error),
    #[error("the router refused what a client sent")]
    Router(#[from] router::Error),
}

pub type Result<T> = result::Result<T, Error>;
