# Status and roadmap

Atom is a degree project with a signed plan, and this page says exactly how far along it is.

## Built

| Part | Where | Notes |
| --- | --- | --- |
| Route hash | `atom-core` | Pinned by golden-value tests. |
| Routing schema | `atom-core` | Immutable, validated, fuzzed against a model. |
| Range lock types | `atom-core` | Cells, areas, `LockTable`. |
| Wire protocol | `atom-core` | Ten messages, a decoder that never panics. |
| Local routing | `atom-client` | One atomic pointer, strictly-newer installs. |
| The router as a library | `atom-router` | Schema, clients, move journal, audit log, two stores. |
| Reference system and test data | `atom-api` | One database, or the database the routing schema names. |
| The router as a server | `atom-router` | TCP, one task per connection, pushes to registered clients. |
| Push and pull clients | `atom-client` | Two modes of one client. |
| The router and propagation processes | `atom-lab` | `atom-router` and `atom-propagation`. |
| Leases | `atom-client`, `atom-router` | Renewal, strict and soft TTL, waiting out a client that disconnects. |
| Range locks and the write guard | `atom-client` | Held across connects and reconnects. Push clients only. |
| Shard move | `atom-router`, `atom-api` | Copy, lock, compare, switch, prune, with its safety counts. |
| Load test harness | `bench/` | k6 workload, runner, report, outage and move runs. |
| Measurements | `results/` | Capacity and latency of single, push and pull, router resources, and shard moves. |
| Version check microbenchmark | `atom-db` | 27 µs per check over loopback. |

## Not built or not measured

| Part | What it needs |
| --- | --- |
| Propagation and outage measurements | The runs. The code is built. |
| Scaling over several databases | Seeding each database with only its own hash range, then the runs. |
| Convergence rounds before the lock | Not built (the plan's cut line). |
| Moving a single customer | Not built. |
| Locks for pull clients | Not built, so a move is not safe while pull clients write. |
| The `atdb` operator tool | A placeholder. |
| The `atom-db` facade | Only re-exports the client and the router. |

## The questions the project answers

1. Capacity and latency of push, pull and a single database.
2. The router's resource use per number of instances.
3. Propagation time of a change to all instances.
4. What happens to a client that is disconnected during a change.
5. What happens when the router is down.
6. Whether a version can be activated safely during a shard move.

See the essay for what has been measured for each.
