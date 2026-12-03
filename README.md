# Atom

Sharding PostgreSQL without a router in the request path.

Degree project at ParkingAid AB (2026-09-17 to 2026-12-04), Vincent Brodin.
Supervisor: Ludwig Jörgensborg.

Atom is a prototype that investigates how PostgreSQL data can be split across several servers
with sharding, so that ordinary requests go **directly to the right database**
without passing through a central service. The project plan (in Swedish) is in
[`writeups/plan/`](writeups/plan/ProjektplanExamensarbete.md); this repository is where the
project itself is written.

## The name

Democritus and his teacher Leucippus asked what happens if you keep cutting something in half. Their answer was that the cutting must stop at a piece that cannot be cut any further: the *atomos*, "uncuttable". This project works the same way. A database is split again and again, and a customer is the atom: always on exactly one shard, never divided across two.

## Crates

| Crate | Who uses it | Role |
| --- | --- | --- |
| `atom-core` | internal | Shared types: `RouteHash`, routing schema, wire protocol, checksum tree. |
| `atom-api` | none (not published) | The example parking API that the experiments measure. |
| `atom-client` | internal (use `atom-db`) | Local routing, leases, lock handshake, write guards. |
| `atom-router` | internal (use `atom-db`) | The router as a library: you plug in storage and data movement through traits. |
| `atom-lab` | none (not published) | The processes the experiments run: the router (`atom-router`) and the propagation measurement (`atom-propagation`). |
| `atom-cli` | operators | The CLI as a library plus a thin `main.rs`. `cargo install atom-cli` installs the `atdb` binary. |
| `atom-db` | everyone | Pure library and the front door: re-exports `atom-client` and `atom-router` behind features, version-locked together. |

Everything is keyed on a 64-bit `RouteHash` computed from the customer ID by a `RouteKey` trait, so only the application ever sees its own ID type.

```sh
atdb register db --url postgres://... --name orders-2 --host ROUTER:PORT
atdb split 0x8000000000000000 --name orders-2 --host ROUTER:PORT
atdb status --host ROUTER:PORT
```

These commands are the planned interface, not yet implemented.

## Terminology

| Term | Meaning |
| --- | --- |
| **Router** | The central control service. Owns the authoritative routing schema. Never in the request path. |
| **Client** | An API instance. Holds a local copy of the routing schema and talks to the databases directly. |
| **Range** | A contiguous stretch of the 64-bit hash space, from one `RouteHash` to another, both included. |
| **Route** | A range and the database it goes to. The routing schema is a sorted list of routes covering the whole hash space, and the routes can be cut at any hash, so a database holds one route or many. The plan's virtual shards are these routes: one can be split and moved without changing any shard key or touching a row. |
| **Override** | A layer-1 entry that pins one customer to a specific database, regardless of the range their hash falls in. |
| **Selector** | The unit of a lock or move: either a hash `Range` or a single `Customer`. |
| **Routing schema** | Versioned, immutable value: `customer override / range -> physical database`. |
| **Data plane** | Client -> local routing table -> PostgreSQL. |
| **Control plane** | Router <-> clients over persistent TCP connections. |

## Architectures compared

1. **Reference:** one PostgreSQL database, no sharding.
2. **Pull:** sharding with local routing; the routing version is checked against the router before every request.
3. **Push:** sharding with local routing; the router keeps a persistent TCP connection to every client and pushes changes. This is the main design.

## Design

### Routing and leases

- Each client reads its local routing schema for ~99% of requests, with no router involvement.
- Every schema sent to a client carries a **TTL, per client**. Any schema update refreshes that client's TTL.
- A client renews its lease three times per TTL. This doubles as a **heartbeat**: the router learns which connections are alive and which have drifted.
- The TTL is also the safety bound for disconnected clients: after `last_renewal + TTL + margin` the router knows a client can no longer write with its old schema. A client whose connection drops is waited for until then.
- When the TTL has run out, a **strict** client stops serving. A **soft** client keeps answering reads from the schema it holds, but refuses writes, since it cannot know what is being moved.

### Routing layers

The routing schema is one immutable value, replaced by an atomic pointer swap on every change:

- `version`.
- `routes`: a sorted `Box<[Route]>`, each route a `Range` (both ends included) and the `DatabaseId` that holds it. The routes cover the whole hash space from 0 to `u64::MAX` with no gap and no overlap, and two neighbours never point at the same database, so a lookup always finds exactly one database and the routes are the smallest possible description.
- `overrides`: a map from the full `RouteHash` of a customer to a `DatabaseId`.
- `databases`: the directory from `DatabaseId` to connection info, versioned with the rest so a route never points at a database a client cannot reach.

A `DatabaseId` is an index into `databases` (a `u32` on the wire and in the store). The router assigns it when a database is registered, it is persisted, and it is never reused: a removed database leaves a hole. A database that a route or an override still points to cannot be removed.

The schema is rebuilt, never edited in place. Every operation (`assign` a range to a database, `set_override`, `clear_override`, `add_database`, `remove_database`) returns a new schema and ends with `check_invariants`, which asserts the rules above in debug builds. The same rules (`validate`) refuse a corrupt message or store with an error in every build. A fuzz test applies random operations and compares every lookup with a naive model, so a hole in the routes is found the moment it appears. Locks are not part of the schema (see Range locks).

Lookup order on every request:

1. **Layer 1, customer overrides:** `customer_id -> database`. If it hits, use it.
2. **Layer 2, ranges:** `hash(customer_id) -> range -> database`, a binary search over the sorted routes, so a lookup costs `O(log n)` in the number of ranges.

A customer is not bound to a range; the range only says where they live by default. A hot customer that cannot be balanced by splitting is moved out with an override (for example, the upper half moves to B, but customer ABC123 moves to C).

Each row stores a fixed-width 64-bit `route_hash`, so a range is one contiguous, indexed range of that column. The hash function is fixed and uniform, so equal slices of the hash space hold about equal numbers of customers, and ranges can be cut at any hash, which gives each database the share that fits it. A split is an assignment of part of a range to another database and is a metadata-only schema change; the physical copy is a separate step using the move protocol.

### Router state

The router is a single instance, so there is no leader and no election. Its state lives in its own embedded SQLite file, not in one of the customer databases, which would need an Atom table there and tie the router to a database it moves data in. The storage is a `Store` trait with an in-memory implementation for tests and SQLite as the default.

- **Persisted:** the registered databases (the directory inside every schema version), every schema version, the move journal (the step each move has reached) and the audit log of versions and acks.
- **Not persisted:** leases, connections and renewal times. They are rebuilt from `Hello(version)` after a restart, and renewals never touch the disk.
- **Corrupt store:** the router refuses to start. It never starts empty, because an empty router would forget every database and version.
- **Order:** a new version is written before it is sent, so a restarted router never reuses or lowers a version. "Unlock sent" is journaled before it is sent. A move that was in flight at a restart is aborted, and a range is only pruned when the journal shows the unlock was persisted and acked or lapsed.

### Wire protocol

Messages between the router and a client are length-prefixed frames: a `u32` byte length, then one message that starts with a one-byte tag. All integers are big-endian and fixed width, so a message is read with no parsing state and no allocation beyond the schema it carries. There is no serialization dependency: `atom-core` writes and reads the bytes itself.

| Tag | Message | Direction | Fields |
| --- | --- | --- | --- |
| 1 | `Hello` | client to router | `version` |
| 2 | `Schema` | router to client | `ttl_ms`, the schema |
| 3 | `Renew` | client to router | none |
| 4 | `Ack` | client to router | `version` |
| 5 | `Lock` | router to client | `lock id`, first and last cell, reason (`Move` or `Split`), `timeout_ms` |
| 6 | `LockConfirm` | client to router | `lock id` |
| 7 | `Unlock` | router to client | `lock id`, `ttl_ms`, the schema |
| 8 | `Check` | client to router | `version` |
| 9 | `Current` | router to client | none |
| 10 | `Released` | client to router | `lock id`, `held` |

- The schema is sent whole: version, lock bits, routes, overrides (sorted by hash, so the same schema always gives the same bytes) and the database directory, where a removed database is a hole so ids stay put.
- A frame is at most 16 MiB. `decode` answers "not all here yet" for a frame that is still arriving, and an error for bytes that can never be a message. A decoder returns an error on a short frame, an unknown tag, a length over the limit, trailing bytes or a corrupt schema, and never panics. A received schema is rebuilt with `Schema::new`, so it passes `validate` like a schema from the store.
- `Hello` starts a **push** connection: the client is registered and every later schema is sent to it. `Check` is the **pull** model's version check and registers nothing: the router answers with the `Schema` if the client is behind and `Current` if not, so a check is always answered.
- The lock timeout is carried in `Lock`, in milliseconds, so the router and every client count the same value and it can differ per move.
- `Unlock` names the lock it releases. A client installs the schema only if it is strictly newer, but it always releases that lock and always sends `Ack` with the version it now has, so a repeated or reordered `Unlock` is harmless and the move can still finish. `Unlock` for a lock the client does not hold is answered with `Ack` and nothing else.

### Range locks

- Locks are **range based**. Only the part of the hash space being changed is locked; everything else keeps running, and reads are never blocked. A customer move locks the part its hash falls in, whether or not the customer is overridden. Several locks can be active at once, and each records what is locked and why.
- Locks are **not part of the schema**. The schema is immutable and versioned, and a client only installs a newer version, but a lock changes without a version and is undone by a timeout. The client keeps a separate lock state next to the schema, so installing a schema never has to rebuild it. The granularity is the cell grid of the schema (`2^lock_bits` cells, the top bits of the hash), and a range is rounded outward to whole cells.
- A write counts itself in-flight for the locked area it falls in first and checks the held flag second. A lock sets the flag first and waits for the count to reach zero second. Both use sequentially consistent ordering, otherwise a write can slip past the drain. The route lookup comes after the check.
- Handshake: router sends `Lock(range)`, each client holds new writes to the range, drains in-flight writes, replies `LockConfirm`. After the work, router sends `Unlock(new_schema)`. An unlock always carries a new schema.
- Writes held at a lock must look up their route *after* waking, so they land on the new owner.
- Clients auto-unlock (and the change aborts) if no `Unlock` arrives within a lock timeout.
- A client that connects or reconnects during a lock is sent the `Lock` ahead of the schema.
- After the `Unlock` a client reports in `Released` how many writes had waited.
- Locks reach push clients only. A move while pull clients write is not safe.

### Dynamic sharding (non-locking split)

`Mover::split` moves a hash range. Moving a single customer (an override) is not built. Overlapping moves are never in flight at the same time, and a range with an override inside is refused.

Example: database A holds the whole hash space and its upper half is moved to B, an empty database registered with the router as a spare.

1. **Copy:** the rows of the upper half are read from A and written to B. Clients keep writing to A.
2. **Lock:** `Lock(upper half)`. Once every client confirms, A is quiescent for that range.
3. **Compare:** read both sides and compare their checksum trees. If they differ, copy or delete the differing rows on B and compare again. Abort if they still differ, or if this outlasts the lock timeout. Repeated convergence rounds before the lock are not built.
4. **Unlock:** `Unlock(new_schema)` pointing the upper half at B. Wait until every client has acked, or the lease of a disconnected one has lapsed.
5. **Prune:** delete the upper half from A, except rows added or changed there since the comparison.

Clients never record edits. Correctness comes from the checksum tree, so a client
dying mid-move cannot lose data. Every state transition is logged by the router
for audit.

### Operator CLI (planned)

Nothing is rebalanced automatically (out of scope in the plan). The plan is that `atdb` talks to the router's admin API, and that clients report per-range counters and hot customers so the CLI can show load. None of this is built: a move is started with the line `split FIRST LAST SOURCE TARGET` on the router's `--admin` port.

### Safety invariant

No acknowledged write may be lost or land on the wrong shard. Checked by
range checksums between source and target, by counting the rows written to the
source after the final comparison, and by the load test, which looks up every
acknowledged write on the database that owns it.

## Structure

```
.
├── README.md
├── AGENTS.md                Pointers for agents and contributors
├── CONTRIBUTING.md          Setup, just recipes, lints, formatting, commits
├── writeups/                Everything that is written for school
│   ├── plan/                Project plan (Swedish): md, typst source, PDF
│   └── essay/               The final essay (Typst): Examensrapport.typ, chapters/, data/ (results), refs.yml
├── code-standards/          Submodule: shared style (S-…) and performance (P-…) rules, review and commit skills
├── STANDARDS.local.md       What is specific to Atom: gate, hot paths, overrides
├── docs/                    The book (mdBook): concepts, reference, guides
├── crates/                  Rust workspace (may move to its own repo)
│   ├── atom-api/            The example API that is measured
│   ├── atom-lab/            The experiment processes
│   ├── atom-core/           Shared types: RouteHash, routing schema, wire protocol, checksum tree
│   ├── atom-client/         Library for applications: local routing, leases, lock handshake, write guards
│   ├── atom-router/         Library for router authors: schema, leases, locks, shard-move orchestrator, admin API
│   ├── atom-cli/            CLI library + thin main.rs, binary `atdb` (placeholder)
│   └── atom-db/             Pure library facade; re-exports atom-client and atom-router behind features
├── bench/                   k6 workload, runner and report scripts
├── infra/                   docker-compose: PostgreSQL shards, router, API instances
├── results/                 Raw data, configs, versions of every run
├── .claude/skills/          review, commit (copies; the rules are in code-standards/)
├── justfile                 Recipes: check, fmt, clippy, test, bench, dist, plan, ...
├── Cargo.toml               Workspace, shared dependencies and lint policy
├── clippy.toml  rustfmt.toml  deny.toml  taplo.toml  rust-toolchain.toml
└── .githooks/  .github/     commit-msg hook and CI
```

## Code guidelines

All Rust follows [code-standards/rust/STYLE.md](code-standards/rust/STYLE.md) and [code-standards/rust/PERFORMANCE.md](code-standards/rust/PERFORMANCE.md), enforced where possible by `clippy.toml` and `just check`. See [CONTRIBUTING.md](CONTRIBUTING.md). Any change made for speed cites a benchmark (P-MEASURE).

## Stack

Rust, Axum, SQLx, PostgreSQL, k6, Docker, Typst (for the plan PDF).

License: MIT OR Apache-2.0 (see `LICENSE-MIT` and `LICENSE-APACHE`).

## Building the writeups

```sh
just plan    # the project plan PDF
just essay   # the essay PDF (draft: unmeasured numbers show as dashed boxes)
```
