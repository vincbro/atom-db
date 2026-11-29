use std::future;

use atom_client::Client;
use atom_core::RouteHash;
use sqlx::{PgPool, postgres::PgPoolOptions};

use crate::error::{Error, Result};

/// Picks the database a customer's rows are on. The reference system has one;
/// the pull and push systems answer from the routing schema. Everything else in
/// the API is shared, so a difference in a measurement is the routing.
pub trait Pools: Send + Sync + 'static {
    /// The pool of the database that holds the customer with this hash.
    fn pool(&self, hash: RouteHash) -> impl Future<Output = Result<&PgPool>> + Send;
}

/// The reference system: one database, no routing.
#[derive(Clone, Debug)]
pub struct Single {
    pool: PgPool,
}

impl Single {
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

impl Pools for Single {
    fn pool(&self, _hash: RouteHash) -> impl Future<Output = Result<&PgPool>> + Send {
        future::ready(Ok(&self.pool))
    }
}

/// The push and pull systems: the database is the one the routing schema names.
///
/// There is one pool per database in the schema the client first fetched, so a
/// database added later has no pool until the API is restarted.
#[derive(Debug)]
pub struct Routed {
    client: Client,
    /// Indexed by database id. A removed database has no pool.
    pools: Box<[Option<PgPool>]>,
}

impl Routed {
    /// Opens `connections` connections to every database the client's schema lists.
    pub async fn connect(client: Client, connections: u32) -> Result<Self> {
        let schema = client.routing().snapshot();
        let mut pools = Vec::with_capacity(schema.databases().len());
        for database in schema.databases() {
            pools.push(match database {
                Some(database) => Some(
                    PgPoolOptions::new()
                        .max_connections(connections)
                        .connect(&database.url)
                        .await?,
                ),
                None => None,
            });
        }
        Ok(Self {
            client,
            pools: pools.into(),
        })
    }
}

impl Pools for Routed {
    async fn pool(&self, hash: RouteHash) -> Result<&PgPool> {
        let database = self.client.lookup(hash).await?;
        self.pools
            .get(database.0)
            .and_then(Option::as_ref)
            .ok_or(Error::NoPool(database.0))
    }
}
