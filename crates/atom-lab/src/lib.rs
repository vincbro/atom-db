//! What the two experiment binaries share: the first schema, and errors.

use std::collections::HashMap;

use atom_core::{Database, DatabaseId, Range, Route, RouteHash, Schema, Version};

mod error;
pub use error::{Error, Result, describe};

/// The lock grid of the first schema. The experiments do not lock yet.
const LOCK_BITS: u8 = 10;

/// Version 1: the hash space cut in equal parts, one for each database in order.
/// With one database that is a single route over everything.
pub fn first_schema(databases: Vec<Database>) -> Result<Schema> {
    let count =
        u64::try_from(databases.len()).map_err(|_| Error::Usage("too many databases".into()))?;
    if count == 0 {
        return Err(Error::Usage("at least one database is needed".into()));
    }
    let step = u64::MAX / count;
    let routes: Box<[Route]> = (0..count)
        .map(|index| Route {
            range: Range {
                first: RouteHash(index * step),
                last: RouteHash(if index + 1 == count {
                    u64::MAX
                } else {
                    (index + 1) * step - 1
                }),
            },
            database: DatabaseId(usize::try_from(index).unwrap_or(usize::MAX)),
        })
        .collect();
    let databases: Box<[Option<Database>]> = databases.into_iter().map(Some).collect();
    Ok(Schema::new(
        Version(1),
        LOCK_BITS,
        routes,
        HashMap::new(),
        databases,
    )?)
}
