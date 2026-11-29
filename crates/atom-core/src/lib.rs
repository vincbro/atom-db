//! Shared types for atom-db: route hash, routing schema, wire protocol and checksum tree.
//!
//! Placeholder release: the crate is under development.

pub mod checksum;
mod database;
mod hash;
pub mod lock;
pub mod schema;
mod selector;
#[cfg(test)]
mod strategies;
mod version;
pub mod wire;

pub use database::{Database, DatabaseId};
pub use hash::{RouteHash, RouteKey};
pub use lock::{Area, Cell, Lock, LockId, LockTable, Reason};
pub use schema::{Route, Schema};
pub use selector::{Range, Selector};
pub use version::Version;
pub use wire::Message;
