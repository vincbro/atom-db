use std::result;

use atom_core::wire;

use crate::{
    client::ClientId,
    journal::{MoveId, MoveStep},
    store,
};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the store failed")]
    Store(#[from] store::Error),
    #[error("a message could not be encoded")]
    Wire(#[from] wire::Error),
    #[error("the store holds no router: nothing was ever written to it")]
    NotInitialised,
    #[error("the store already holds a router")]
    AlreadyInitialised,
    #[error("version {got} is not above the current version {current}")]
    NotNewer { current: u64, got: u64 },
    #[error("client {client} claims version {claimed}, but the router is at {current}")]
    ClientAhead {
        client: ClientId,
        claimed: u64,
        current: u64,
    },
    #[error("client {0} has not said hello")]
    UnknownClient(ClientId),
    #[error("move {0} does not exist or is over")]
    UnknownMove(MoveId),
    #[error("move {id} cannot go from {from:?} to {to:?}")]
    IllegalStep {
        id: MoveId,
        from: MoveStep,
        to: MoveStep,
    },
    #[error("a move reaches `UnlockSent` through `unlock`, which carries the new schema")]
    UseUnlock,
    #[error("the area is held by move {0}")]
    Overlap(MoveId),
    #[error("the router does not take this message from a client")]
    Unexpected,
}

pub type Result<T> = result::Result<T, Error>;
