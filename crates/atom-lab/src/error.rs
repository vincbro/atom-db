use std::{error, io, result};

use atom_client::client;
use atom_core::schema;
use atom_router::{mover, router, server, store};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Usage(String),
    #[error("io: {0}")]
    Io(#[from] io::Error),
    #[error("router: {0}")]
    Router(#[from] router::Error),
    #[error("store: {0}")]
    Store(#[from] store::Error),
    #[error("server: {0}")]
    Server(#[from] server::Error),
    #[error("client: {0}")]
    Client(#[from] client::Error),
    #[error("schema: {0}")]
    Schema(#[from] schema::Error),
    #[error("api: {0}")]
    Api(#[from] atom_api::Error),
    #[error("move: {0}")]
    Move(#[from] mover::Error),
}

pub type Result<T> = result::Result<T, Error>;

/// An error and everything under it, on one line: `router: store: the database file could not be used: unable to open database file`.
#[must_use]
pub fn describe(error: &dyn error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }
    text
}
