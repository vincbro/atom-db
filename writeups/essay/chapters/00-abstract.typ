#import "../lib.typ": *
#import "../data.typ": results

= Abstract

This thesis investigates how PostgreSQL data can be split across several database servers with sharding, so that ordinary requests go straight to the right database without passing through a central router. I built a prototype called Atom in Rust, using Axum and SQLx. Each API instance keeps a local routing table and chooses the database itself, while a control service, the router, keeps the tables consistent over persistent TCP connections using per-client leases and range-based locks.

I compared three solutions: a single database, a pull model that checks the routing version with the router before every request, and a push model in which the router distributes changes. The results are also set against the figures PlanetScale has published for Neki, a sharded Postgres that keeps a router layer in the request path. In the test environment the push model reached a capacity of #num(results.capacity.push, unit: [requests/s]), against #num(results.capacity.single, unit: [requests/s]) for a single database and #num(results.capacity.pull, unit: [requests/s]) for the pull model. A shard move of #num(results.move.rows) rows completed in #num(results.move.runs) runs with #num(results.move.lost_writes) lost writes and a write lock of at most #num(results.move.lock_ms_max, unit: [ms]). The conclusions apply to the prototype and the test environment only.

#todo[Rewrite the abstract last, once every measurement is in. State the main result, the comparison with Neki in one sentence, and the answer to the main question. Half a page at most.]

*Keywords:* sharding, PostgreSQL, local routing, leases, shard move, Rust
