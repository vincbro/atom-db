#import "../lib.typ": *
#import "../data.typ": results

= Abstract

This thesis investigates push-based routing for sharded PostgreSQL: how data can be split across several database servers so that ordinary requests go straight to the right database without passing through a central router. I built a prototype called Atom in Rust, using Axum and SQLx. Each API instance keeps a local routing table and chooses the database itself, while a control service, the router, keeps the tables consistent over persistent TCP connections using per-client leases and range-based locks.

I compared three solutions: a single database, a pull model that checks the routing version with the router before every request, and a push model in which the router distributes changes. On one database the three could not be separated in capacity, since the database was the limit. When API instances and databases were added together, both push and pull grew to about 3.6 times their capacity with four of each, and push stayed one load step ahead: #num(results.growth.last().push) against #num(results.growth.last().pull) requests per second. Push also had a lower p99 latency, used almost no router processor time and kept serving requests for a limited time when the router was down, while pull stopped at once. A shard move of #num(results.move.rows) rows was made #num(results.move.runs) times with #num(results.move.lost_writes) lost writes and a write lock of at most #num(results.move.lock_ms_max, unit: [ms]).

The conclusion is that routing data can be delivered outside the request path with versioned tables, leases and range locks, at the price of a more complex protocol. The measurements were made on one computer and apply to the prototype and that environment only.

*Keywords:* sharding, PostgreSQL, local routing, leases, shard move, Rust
