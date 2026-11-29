# The route hash

Every customer has a **route hash**: a 64-bit number that decides where their rows live. The hash is stored in a `route_hash` column on every row of every table, so a range of the hash space is one contiguous, indexed range of that column.

## The function

`RouteHash::of_bytes` is FNV-1a followed by the murmur3 finalizer. FNV-1a alone leaves the top bits weak for short inputs, and the finalizer spreads every input bit over all output bits, so equal slices of the hash space hold about equal numbers of customers. Rust's `DefaultHasher` is not used because it may change between releases.

The function is **part of the stored data**. Changing it means rehoming every row, so it is pinned by golden-value tests in `atom-core`.

## Your customer type

An application keeps its own id type. It implements one trait and nothing else about Atom leaks into it:

```rust,ignore
use atom_core::{RouteHash, RouteKey};

struct CustomerId(i64);

impl RouteKey for CustomerId {
    fn route_hash(&self) -> RouteHash {
        RouteHash::of_bytes(&self.0.to_be_bytes())
    }
}
```

The bytes you hash must never change for a customer, because the hash is what the rows were stored under. The reference system hashes the id as eight big-endian bytes.

## In PostgreSQL

A `u64` does not fit PostgreSQL's signed `bigint`, so the column stores the same 64 bits read as signed: `0` stays `0`, `u64::MAX` is `-1` and `1 << 63` is `i64::MIN`. No bit is lost, and a range that crosses the sign bit is two ranges in SQL. The reference system's `hash_column` function does the conversion.
