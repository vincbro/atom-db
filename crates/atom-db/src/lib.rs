//! Shard PostgreSQL without a router in the request path. The front door that re-exports the client and router.
//!
//! Under development. The `client` feature (on by default) re-exports `atom-client`,
//! and the `router` feature re-exports `atom-router`.

#[cfg(feature = "client")]
pub use atom_client as client;
#[cfg(feature = "router")]
pub use atom_router as router;
