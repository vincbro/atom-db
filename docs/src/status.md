# Status and roadmap

Atom is a degree project with a signed plan, and this page says exactly how far along it is.

## Built

| Part | Where | Notes |
| --- | --- | --- |
| Route hash | `atom-core` | Pinned by golden-value tests. |
| Routing schema | `atom-core` | Immutable, validated, fuzzed against a model. |
| Range lock types | `atom-core` | Cells, areas, `LockTable`. |
| Wire protocol | `atom-core` | Seven messages, a decoder that never panics. |
| Local routing | `atom-client` | One atomic pointer, strictly-newer installs. |
| The router as a library | `atom-router` | Schema, clients, move journal, audit log, two stores. |
| Reference system and test data | `atom-api` | One database, or the database the routing schema names. |
| The router as a server | `atom-router` | TCP, one task per connection, pushes to registered clients. |
| Push and pull clients | `atom-client` | Two modes of one client. |
| The router and propagation processes | `atom-lab` | `atom-router` and `atom-propagation`. |
| Load test harness | `bench/` | k6 workload, runner and report. |
| First measurement | `results/single` | Capacity 7 000 requests per second. |
| Version check microbenchmark | `atom-db` | 27 µs per check over loopback. |

## Not built

| Part | Planned step | What it needs |
| --- | --- | --- |
| Push and pull measurements | 5 (the code is built) | The runs: capacity and latency of push and pull, the router's resource use at 2 to 16 instances, and propagation at 4, 16 and 64. |
| Outage experiments | 6 (the code is built) | The runs: kill the router and record the success share for pull, push strict and push soft, and the recovery time. |
| Locks in the `atom-api` write path | 7 (the guard is built) | The API takes its writes through `Client::write`; the tests drive the library. |
| Moves on PostgreSQL | 8 (the move is built on `MemoryData`) | A PostgreSQL `Data` implementation and the move runs of step 9. |
| The `atdb` operator tool | cut line | A placeholder. The experiments drive the library directly. |
| The `atom-db` facade | cut line | A placeholder that reserves the crate name. |

## The questions the project answers

1. Capacity and latency of push, pull and a single database.
2. The router's resource use per number of instances.
3. Propagation time of a change to all instances.
4. What happens to a client that is disconnected during a change.
5. What happens when the router is down.
6. Whether a version can be activated safely during a shard move.
7. How the results compare with other systems of its kind.

Questions 1 to 3 need the step 5 runs, 4 and 5 need step 6, and 6 needs steps 7 and 8.
