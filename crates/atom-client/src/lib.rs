//! Application-side library for atom-db: local routing, leases and write guards. Depend on atom-db instead.
//!
//! Under development: for now the crate holds the client's routing schema and the
//! connection to the router, in push or pull mode.

pub mod client;
pub mod guard;
pub mod lease;
pub mod routing;

pub use client::{Client, Mode, Write};
pub use guard::{Guard, Ticket};
pub use lease::{Lease, Policy};
pub use routing::Routing;
