//! The rows of the API's three tables as the shard move sees them: one identity and one
//! digest per row, and a way to copy and delete rows between databases.

use atom_core::{DatabaseId, Range, RouteHash, Schema, checksum::Row};
use atom_router::Data;
use sqlx::PgPool;

use crate::{
    customer,
    error::{Error, Result},
    pools,
};

/// Rows handled per statement, so a statement and its arrays stay a size PostgreSQL likes.
const CHUNK: usize = 5_000;
/// A row's key is its table in the top byte and its id below.
const TABLE_SHIFT: u32 = 56;
const ID_MASK: u64 = (1 << TABLE_SHIFT) - 1;
/// The first hash that is negative once stored as a signed bigint.
const SIGN_BIT: u64 = 1 << 63;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Table {
    Customers,
    Vehicles,
    Sessions,
}

impl Table {
    const ALL: [Self; 3] = [Self::Customers, Self::Vehicles, Self::Sessions];

    fn tag(self) -> u64 {
        match self {
            Self::Customers => 0,
            Self::Vehicles => 1,
            Self::Sessions => 2,
        }
    }

    /// The hash, the id and a digest of every column of the rows whose hash is in a range.
    fn digests(self) -> &'static str {
        match self {
            Self::Customers => {
                "SELECT route_hash, id, hashtextextended(concat_ws('|', id, name), 0) \
                 FROM customers WHERE route_hash BETWEEN $1 AND $2"
            }
            Self::Vehicles => {
                "SELECT route_hash, id, \
                 hashtextextended(concat_ws('|', customer_id, id, plate), 0) \
                 FROM vehicles WHERE route_hash BETWEEN $1 AND $2"
            }
            Self::Sessions => {
                "SELECT route_hash, id, hashtextextended(concat_ws('|', customer_id, id, \
                 vehicle_id, started_ms, coalesce(ended_ms::text, '-')), 0) \
                 FROM parking_sessions WHERE route_hash BETWEEN $1 AND $2"
            }
        }
    }

    fn delete(self) -> &'static str {
        match self {
            Self::Customers => {
                "DELETE FROM customers WHERE route_hash = ANY($1) AND (route_hash, id) IN \
                 (SELECT * FROM unnest($1::bigint[], $2::bigint[]))"
            }
            Self::Vehicles => {
                "DELETE FROM vehicles WHERE route_hash = ANY($1) AND (route_hash, id) IN \
                 (SELECT * FROM unnest($1::bigint[], $2::bigint[]))"
            }
            Self::Sessions => {
                "DELETE FROM parking_sessions WHERE route_hash = ANY($1) AND (route_hash, id) IN \
                 (SELECT * FROM unnest($1::bigint[], $2::bigint[]))"
            }
        }
    }
}

/// The databases of a routing schema, as the shard move reads and changes them.
///
/// The rows of a customer are in three tables, and a move takes all of them: a row is
/// named by its hash and a key made of its table and id, and its digest covers every
/// column. A copied row keeps its id, and the session id sequence of the target is moved
/// past the highest copied id so that rows the target creates later cannot collide.
#[derive(Debug)]
pub struct PgData {
    pools: Box<[Option<PgPool>]>,
}

impl PgData {
    /// Opens `connections` connections to every database the schema lists.
    pub async fn connect(schema: &Schema, connections: u32) -> Result<Self> {
        Ok(Self {
            pools: pools::open(schema, connections).await?,
        })
    }

    fn pool(&self, database: DatabaseId) -> Result<&PgPool> {
        self.pools
            .get(database.0)
            .and_then(Option::as_ref)
            .ok_or(Error::NoPool(database.0))
    }
}

impl Data for PgData {
    type Error = Error;

    async fn rows(&self, database: DatabaseId, range: Range) -> Result<Vec<Row>> {
        let pool = self.pool(database)?;
        let mut rows = Vec::new();
        for (first, last) in signed_ranges(range) {
            for table in Table::ALL {
                let found: Vec<(i64, i64, i64)> = sqlx::query_as(table.digests())
                    .bind(first)
                    .bind(last)
                    .fetch_all(pool)
                    .await?;
                rows.extend(found.into_iter().map(|(hash, id, digest)| Row {
                    hash: customer::column_hash(hash),
                    key: key(table, id),
                    digest: u64::from_ne_bytes(digest.to_ne_bytes()),
                }));
            }
        }
        Ok(rows)
    }

    async fn copy(&self, source: DatabaseId, target: DatabaseId, rows: &[Row]) -> Result<()> {
        let (from, to) = (self.pool(source)?, self.pool(target)?);
        for table in Table::ALL {
            let named = named(table, rows);
            for chunk in named.chunks(CHUNK) {
                let (hashes, ids) = unzip(chunk);
                match table {
                    Table::Customers => copy_customers(from, to, &hashes, &ids).await?,
                    Table::Vehicles => copy_vehicles(from, to, &hashes, &ids).await?,
                    Table::Sessions => copy_sessions(from, to, &hashes, &ids).await?,
                }
            }
        }
        Ok(())
    }

    async fn delete(&self, database: DatabaseId, rows: &[Row]) -> Result<()> {
        let pool = self.pool(database)?;
        for table in Table::ALL {
            let named = named(table, rows);
            for chunk in named.chunks(CHUNK) {
                let (hashes, ids) = unzip(chunk);
                sqlx::query(table.delete())
                    // a kept plan turns generic and probes the index once per named row
                    .persistent(false)
                    .bind(hashes)
                    .bind(ids)
                    .execute(pool)
                    .await?;
            }
        }
        Ok(())
    }
}

fn key(table: Table, id: i64) -> u64 {
    (table.tag() << TABLE_SHIFT) | (u64::from_ne_bytes(id.to_ne_bytes()) & ID_MASK)
}

/// The (hash, id) of every row of `table` in `rows`, as the columns store them, in order:
/// a chunk then names few hashes, which keeps its statement on the `route_hash` index.
fn named(table: Table, rows: &[Row]) -> Vec<(i64, i64)> {
    let mut named: Vec<(i64, i64)> = rows
        .iter()
        .filter(|row| row.key >> TABLE_SHIFT == table.tag())
        .map(|row| {
            let id = u64::from_ne_bytes((row.key & ID_MASK).to_ne_bytes());
            (
                customer::hash_column(row.hash),
                i64::from_ne_bytes(id.to_ne_bytes()),
            )
        })
        .collect();
    named.sort_unstable();
    named
}

fn unzip(named: &[(i64, i64)]) -> (Vec<i64>, Vec<i64>) {
    named.iter().copied().unzip()
}

/// A hash range as the ranges of the signed column: the ones above and below the sign
/// bit are separate ranges there.
fn signed_ranges(range: Range) -> Vec<(i64, i64)> {
    let column = |hash: u64| customer::hash_column(RouteHash(hash));
    let mut ranges = Vec::with_capacity(2);
    if range.first.0 < SIGN_BIT {
        ranges.push((
            column(range.first.0),
            column(range.last.0.min(SIGN_BIT - 1)),
        ));
    }
    if range.last.0 >= SIGN_BIT {
        ranges.push((column(range.first.0.max(SIGN_BIT)), column(range.last.0)));
    }
    ranges
}

async fn copy_customers(from: &PgPool, to: &PgPool, hashes: &[i64], ids: &[i64]) -> Result<()> {
    let found: Vec<(i64, String, i64)> = sqlx::query_as(
        "SELECT id, name, route_hash FROM customers WHERE route_hash = ANY($1) AND (route_hash, id) IN \
         (SELECT * FROM unnest($1::bigint[], $2::bigint[]))",
    )
    .persistent(false)
    .bind(hashes)
    .bind(ids)
    .fetch_all(from)
    .await?;
    let id: Vec<i64> = found.iter().map(|row| row.0).collect();
    let name: Vec<&str> = found.iter().map(|row| row.1.as_str()).collect();
    let hash: Vec<i64> = found.iter().map(|row| row.2).collect();
    sqlx::query(
        "INSERT INTO customers (id, name, route_hash) \
         SELECT * FROM unnest($1::bigint[], $2::text[], $3::bigint[]) \
         ON CONFLICT (id) DO UPDATE SET name = EXCLUDED.name, route_hash = EXCLUDED.route_hash",
    )
    .bind(id)
    .bind(name)
    .bind(hash)
    .execute(to)
    .await?;
    Ok(())
}

async fn copy_vehicles(from: &PgPool, to: &PgPool, hashes: &[i64], ids: &[i64]) -> Result<()> {
    let found: Vec<(i64, i64, String, i64)> = sqlx::query_as(
        "SELECT id, customer_id, plate, route_hash FROM vehicles WHERE route_hash = ANY($1) AND (route_hash, id) IN \
         (SELECT * FROM unnest($1::bigint[], $2::bigint[]))",
    )
    .persistent(false)
    .bind(hashes)
    .bind(ids)
    .fetch_all(from)
    .await?;
    let id: Vec<i64> = found.iter().map(|row| row.0).collect();
    let customer: Vec<i64> = found.iter().map(|row| row.1).collect();
    let plate: Vec<&str> = found.iter().map(|row| row.2.as_str()).collect();
    let hash: Vec<i64> = found.iter().map(|row| row.3).collect();
    sqlx::query(
        "INSERT INTO vehicles (id, customer_id, plate, route_hash) \
         SELECT * FROM unnest($1::bigint[], $2::bigint[], $3::text[], $4::bigint[]) \
         ON CONFLICT (customer_id, id) DO UPDATE SET plate = EXCLUDED.plate, \
         route_hash = EXCLUDED.route_hash",
    )
    .bind(id)
    .bind(customer)
    .bind(plate)
    .bind(hash)
    .execute(to)
    .await?;
    Ok(())
}

/// A session as `parking_sessions` stores it.
type SessionRow = (i64, i64, i64, i64, Option<i64>, i64);

async fn copy_sessions(from: &PgPool, to: &PgPool, hashes: &[i64], ids: &[i64]) -> Result<()> {
    let found: Vec<SessionRow> = sqlx::query_as(
        "SELECT id, customer_id, vehicle_id, started_ms, ended_ms, route_hash \
         FROM parking_sessions WHERE route_hash = ANY($1) AND (route_hash, id) IN \
         (SELECT * FROM unnest($1::bigint[], $2::bigint[]))",
    )
    .persistent(false)
    .bind(hashes)
    .bind(ids)
    .fetch_all(from)
    .await?;
    let highest = found.iter().map(|row| row.0).max();
    let id: Vec<i64> = found.iter().map(|row| row.0).collect();
    let customer: Vec<i64> = found.iter().map(|row| row.1).collect();
    let vehicle: Vec<i64> = found.iter().map(|row| row.2).collect();
    let started: Vec<i64> = found.iter().map(|row| row.3).collect();
    let ended: Vec<Option<i64>> = found.iter().map(|row| row.4).collect();
    let hash: Vec<i64> = found.iter().map(|row| row.5).collect();
    sqlx::query(
        "INSERT INTO parking_sessions (id, customer_id, vehicle_id, started_ms, ended_ms, route_hash) \
         SELECT * FROM unnest($1::bigint[], $2::bigint[], $3::bigint[], $4::bigint[], \
         $5::bigint[], $6::bigint[]) \
         ON CONFLICT (customer_id, id) DO UPDATE SET vehicle_id = EXCLUDED.vehicle_id, \
         started_ms = EXCLUDED.started_ms, ended_ms = EXCLUDED.ended_ms, \
         route_hash = EXCLUDED.route_hash",
    )
    .bind(id)
    .bind(customer)
    .bind(vehicle)
    .bind(started)
    .bind(ended)
    .bind(hash)
    .execute(to)
    .await?;
    if let Some(highest) = highest {
        sqlx::query(
            "SELECT setval('parking_session_ids', greatest(nextval('parking_session_ids'), $1))",
        )
        .bind(highest)
        .execute(to)
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(first: u64, last: u64) -> Range {
        Range {
            first: RouteHash(first),
            last: RouteHash(last),
        }
    }

    #[test]
    fn a_range_above_the_sign_bit_is_one_signed_range() {
        assert_eq!(
            signed_ranges(range(1 << 63, u64::MAX)),
            [(i64::MIN, -1)],
            "the upper half is the negative numbers"
        );
    }

    #[test]
    fn a_range_below_the_sign_bit_is_one_signed_range() {
        assert_eq!(
            signed_ranges(range(0, (1 << 63) - 1)),
            [(0, i64::MAX)],
            "the lower half is the non-negative numbers"
        );
    }

    #[test]
    fn a_range_across_the_sign_bit_is_two_signed_ranges() {
        assert_eq!(
            signed_ranges(range(10, u64::MAX)),
            [(10, i64::MAX), (i64::MIN, -1)],
            "split where the column wraps"
        );
    }

    #[test]
    fn a_key_names_its_table_and_id() {
        let row = Row {
            hash: RouteHash(5),
            key: key(Table::Sessions, 1_234),
            digest: 0,
        };
        assert_eq!(
            named(Table::Sessions, &[row]),
            [(5, 1_234)],
            "found in its own table"
        );
        assert!(named(Table::Vehicles, &[row]).is_empty(), "and in no other");
    }
}
