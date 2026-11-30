//! The parking API the experiments run against.
//!
//! One customer per request, over one PostgreSQL database (the reference system)
//! or over several, with the database picked by [`Pools`].

pub mod app;
pub mod command;
pub mod customer;
mod data;
mod error;
mod pools;
pub mod schema;
pub mod seed;

pub use command::Command;
pub use customer::CustomerId;
pub use data::PgData;
pub use error::{Error, Result};
pub use pools::{Pools, Routed, Single, Writing};
