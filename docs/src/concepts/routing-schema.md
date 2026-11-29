# The routing schema

The routing schema is the table every application instance serves from. It is **one immutable value**: a change builds a new schema and swaps it in, so a reader always sees one consistent version.

## What it holds

| Part | Meaning |
| --- | --- |
| `version` | A number that rises with every change. |
| `lock_bits` | How finely the hash space is cut for [range locks](range-locks.md): `2^lock_bits` cells, from 1 to 16 bits. |
| `routes` | A sorted list of routes. Each route is a range of hashes (both ends included) and the database that holds it. |
| `overrides` | A map from one customer's full route hash to a database, for a customer that must live somewhere other than its range says. |
| `databases` | The directory from database id to name and connection URL. |

## The rules

A schema is only valid if all of these hold, and `Schema::new` refuses anything else with an error:

- The routes **cover the whole hash space**, from 0 to `u64::MAX`, with no gap and no overlap.
- No route is empty, and **two neighbouring routes never point at the same database**. The routes are the smallest possible description.
- Every route and every override points at a **registered database**.
- `lock_bits` is between 1 and 16.

Because of these rules a lookup always finds exactly one database. The same checks run on a schema that arrives in a message or is read from the router's store, so a corrupt one is refused instead of installed. Operations end with the same checks as a debug assertion.

## Looking a customer up

1. If the customer's hash is in `overrides`, that database wins.
2. Otherwise a binary search over `routes` finds the route that holds the hash.

A customer is not bound to a range: the range says where they live *by default*, and an override pins one customer elsewhere. Use an override for a hot customer that splitting cannot balance.

## Changing it

Every operation returns a **new** schema with the version you give it:

| Operation | Effect |
| --- | --- |
| `assign(range, database, version)` | Everything in `range` lives on `database`. Routes that overlap are cut at the edges and equal neighbours are joined. A split assigns the upper half of a route to another database; a move assigns a whole range. |
| `set_override(hash, database, version)` | Pins one customer to a database. |
| `clear_override(hash, version)` | Removes the pin. A customer with none is not an error. |
| `add_database(database, version)` | Registers a database and returns the id it was given. |
| `remove_database(id, version)` | Unregisters it. Its id stays taken, and it fails while a route or an override still uses it. |
| `set_lock_bits(bits, version)` | A finer or coarser lock grid. |

A `DatabaseId` is an index into `databases`. The router hands it out when a database is registered and **never reuses it**: a removed database leaves a hole, so an id in a stored row or an old schema never means a different database later.

```rust,ignore
use std::collections::HashMap;

use atom_core::{
    Database, DatabaseId, Range, Route, RouteHash, Schema, Version,
};

// One database holds the whole hash space.
let schema = Schema::new(
    Version(1),
    4,
    Box::from([Route {
        range: Range { first: RouteHash(0), last: RouteHash(u64::MAX) },
        database: DatabaseId(0),
    }]),
    HashMap::new(),
    Box::from([Some(Database {
        name: "a".into(),
        url: "postgres://a".into(),
    })]),
)?;

// Add a second database and give it the upper half.
let (schema, b) = schema.add_database(
    Database { name: "b".into(), url: "postgres://b".into() },
    Version(2),
);
let schema = schema.assign(
    Range { first: RouteHash(1 << 63), last: RouteHash(u64::MAX) },
    b,
    Version(3),
)?;

assert_eq!(schema.lookup(RouteHash(0)), DatabaseId(0));
assert_eq!(schema.lookup(RouteHash(u64::MAX)), b);
```

## Tested against a model

The schema is checked by a property test that applies hundreds of random sequences of these operations and, after each one, compares every lookup with a naive model that paints ranges one over the other. A hole in the routes shows up the moment it appears.

Looking up costs a few nanoseconds: 2.4 ns for a 512-entry flat table up to 5.4 ns for 64 routes, and the override map dominates once there are many overrides (11.8 ns on a miss with 1024 overrides). Reproduce with `just bench`.
