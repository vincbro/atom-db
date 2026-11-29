//! Router library for atom-db: schema, leases, locks and shard moves. Depend on atom-db instead.
//!
//! The router is a single instance. It holds the authoritative routing schema and
//! keeps its state in a [`Store`]: every schema version, the journal of shard
//! moves and an audit log. Leases, connections and renewals are not stored, since
//! clients rebuild them with `Hello` after a restart.

mod audit;
mod client;
mod journal;
pub mod mover;
pub mod router;
pub mod server;
pub mod store;

pub use audit::{AuditEntry, AuditEvent};
pub use client::ClientId;
pub use journal::{MoveId, MoveRecord, MoveStep};
pub use mover::{Data, MemoryData, Mover};
pub use router::{Config, Frame, Router};
pub use server::Server;
pub use store::{MemoryStore, SqliteStore, Store};
