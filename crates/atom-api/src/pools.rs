use std::future;

use atom_client::{Client, Write};
use atom_core::{DatabaseId, RouteHash, Schema};
use sqlx::{PgPool, postgres::PgPoolOptions};

use crate::error::{Error, Result};

/// Picks the database a customer's rows are on. The reference system has one;
/// the pull and push systems answer from the routing schema. Everything else in
/// the API is shared, so a difference in a measurement is the routing.
pub trait Pools: Send + Sync + 'static {
    /// The pool of the database that holds the customer with this hash.
    fn pool(&self, hash: RouteHash) -> impl Future<Output = Result<&PgPool>> + Send;

    /// The pool a write goes through. Unlike [`Pools::pool`] it keeps the write's place
    /// in flight until it is dropped, so a range lock waits for the query.
    fn writing(&self, hash: RouteHash) -> impl Future<Output = Result<Writing<'_>>> + Send;
}

/// A pool to write through, and for a routed system the write's place in flight.
///
/// Drop it when the query is done, since a lock on the customer's range waits until then.
#[derive(Debug)]
pub struct Writing<'pools> {
    pool: &'pools PgPool,
    _write: Option<Write<'pools>>,
}

impl Writing<'_> {
    #[must_use]
    pub fn pool(&self) -> &PgPool {
        self.pool
    }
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

    fn writing(&self, _hash: RouteHash) -> impl Future<Output = Result<Writing<'_>>> + Send {
        future::ready(Ok(Writing {
            pool: &self.pool,
            _write: None,
        }))
    }
}

/// A pool of `connections` connections for every database the schema lists, indexed by
/// database id. A removed database has no pool.
pub(crate) async fn open(schema: &Schema, connections: u32) -> Result<Box<[Option<PgPool>]>> {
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
    Ok(pools.into())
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
        let pools = open(&schema, connections).await?;
        Ok(Self { client, pools })
    }

    fn pool_of(&self, database: DatabaseId) -> Result<&PgPool> {
        self.pools
            .get(database.0)
            .and_then(Option::as_ref)
            .ok_or(Error::NoPool(database.0))
    }
}

impl Pools for Routed {
    async fn pool(&self, hash: RouteHash) -> Result<&PgPool> {
        let database = self.client.lookup(hash).await?;
        self.pool_of(database)
    }

    async fn writing(&self, hash: RouteHash) -> Result<Writing<'_>> {
        let write = self.client.write(hash).await?;
        let pool = self.pool_of(write.database())?;
        Ok(Writing {
            pool,
            _write: Some(write),
        })
    }
}
