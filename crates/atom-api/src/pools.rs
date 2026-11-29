use atom_core::RouteHash;
use sqlx::PgPool;

/// Picks the database a customer's rows are on. The reference system has one;
/// the pull and push systems answer from the local routing schema. Everything
/// else in the API is shared, so a difference in a measurement is the routing.
pub trait Pools: Send + Sync + 'static {
    fn pool(&self, hash: RouteHash) -> &PgPool;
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
    fn pool(&self, _hash: RouteHash) -> &PgPool {
        &self.pool
    }
}
