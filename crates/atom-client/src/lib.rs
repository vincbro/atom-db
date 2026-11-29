//! Application-side library for atom-db: local routing, leases and write guards. Depend on atom-db instead.
//!
//! Under development: for now the crate holds the client's routing schema.

pub mod routing;

pub use routing::Routing;
