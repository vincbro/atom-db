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
| `atom-core` | internal | Shared types: `ShardHash`, routing schema, wire and admin protocol, checksum tree. |
| `atom-client` | internal (use `atom-db`) | Local routing, leases, lock handshake, write guards. |
| `atom-router` | internal (use `atom-db`) | The router as a library: you plug in storage and data movement through traits. |
| `atom-cli` | operators | The CLI as a library plus a thin `main.rs`. `cargo install atom-cli` installs the `atdb` binary. |
| `atom-db` | everyone | Pure library and the front door: re-exports `atom-client` and `atom-router` behind features, version-locked together. |

Everything is keyed on a 64-bit `ShardHash` computed from the customer ID by a `ShardKey` trait, so only the application ever sees its own ID type.

```sh
atdb register db --url postgres://... --name orders-2 --host ROUTER:PORT
atdb extend 256 --name orders-2 --host ROUTER:PORT
atdb status --host ROUTER:PORT
```

These commands are the planned interface, not yet implemented.

## Terminology

| Term | Meaning |
| --- | --- |
| **Router** | The central control service. Owns the authoritative routing schema. Never in the request path. |
| **Client** | An API instance. Holds a local copy of the routing schema and talks to the databases directly. |
| **Virtual shard (vshard)** | A contiguous slice of the hash space: the top `k` bits of a stored 32-bit customer hash. Growing `k` splits every vshard in two without touching any row. |
| **Override** | A layer-1 entry that pins one customer to a specific database, regardless of their vshard. |
| **Selector** | The unit of a lock or move: either a hash `Range` or a single `Customer`. |
| **Routing schema** | Versioned, layered map `customer override / vshard range -> physical database`. |
| **Data plane** | Client -> local routing table -> PostgreSQL. |
| **Control plane** | Router <-> clients over persistent TCP connections. |

## Architectures compared

1. **Reference:** one PostgreSQL database, no sharding.
2. **Pull:** sharding with local routing; the routing version is checked against the router before every request.
3. **Push:** sharding with local routing; the router keeps a persistent TCP connection to every client and pushes changes. This is the main design.

## Design (current theory)

### Routing and leases

- Each client reads its local routing schema for ~99% of requests, with no router involvement.
- Every schema sent to a client carries a **TTL, per client**. Any schema update refreshes that client's TTL.
- When the TTL reaches 0 the client must request a fresh schema. This doubles as a **heartbeat**: the router learns which connections are alive and which have drifted.
- The TTL is also the safety bound for disconnected clients: after `last_renewal + TTL + margin` the router knows a client can no longer use its old schema.

### Routing layers

Lookup order on every request:

1. **Layer 1, customer overrides:** `customer_id -> database`. If it hits, use it.
2. **Layer 2, ranges:** `hash(customer_id) -> vshard -> range -> database`.

A customer is not bound to a vshard; the vshard only says where they live by default. A hot customer that cannot be balanced by splitting is moved out with an override (for example, range 256-511 moves to B, but customer ABC123 moves to C).

Each row stores a fixed-width `shard_hash`. A vshard is `shard_hash >> (32 - k)`, so each vshard is one indexed range of that column. Growing the vshard table (`k` to `k+1`) is a metadata-only schema change; the physical split is a separate step using the move protocol.

### Range locks

- Locks are **range based**. Only the vshards being changed are locked; everything else keeps running, and reads are never blocked.
- Handshake: router sends `Lock(range)`, each client holds new writes to the range, drains in-flight writes, replies `LockConfirm`. After the work, router sends `Unlock(new_schema)`. An unlock always carries a new schema.
- Writes held at a lock must look up their route *after* waking, so they land on the new owner.
- Clients auto-unlock (and the change aborts) if no `Unlock` arrives within a lock timeout.

### Dynamic sharding (non-locking split)

The same protocol moves any selector: a hash range (split) or one customer (override). Overlapping selectors are never in flight at the same time, and range copies exclude customers that are overridden away.

Example: database A holds vshards 0-511 and is split into A (0-255) and B (256-511).

1. **Provision:** the router starts a new database B (a Docker container for this project).
2. **Baseline:** the router builds a checksum tree for range 256-511 on A and copies the range to B, then builds the tree on B. Clients keep writing to A, unaware.
3. **Converge:** repeat tree comparison rounds; descend only into mismatching chunks and re-copy those rows. Each round is smaller than the last.
4. **Lock:** `Lock(256-511)`. Once every client confirms, A is quiescent for that range.
5. **Final diff:** compare A and B checksum trees one last time; repair any mismatching chunks. If nothing differs, go on.
6. **Unlock:** `Unlock(new_schema)` pointing 256-511 at B. Wait until every client has acked the new schema or its TTL has lapsed.
7. **Prune:** delete 256-511 from A.

Clients never record edits. Correctness comes from the checksum tree, so a client
dying mid-move cannot lose data. Every state transition is logged by the router
for audit.

### Operator CLI

Nothing is rebalanced automatically (out of scope in the plan). `atdb` talks to the router's admin API. Clients report per-vshard counters and top-k hot customers with their TTL heartbeat, and the CLI shows per-database size, load and hot ranges. Rule of thumb: if halving a range balances it, split it; if one customer dominates the range, isolate that customer with an override.

### Safety invariant

No acknowledged write may be lost or land on the wrong shard. Checked by
range checksums between source and target, and by counting requests routed to a
shard that does not own the key.

## Structure

```
.
├── README.md
├── AGENTS.md                Pointers for agents and contributors
├── CONTRIBUTING.md          Setup, just recipes, lints, formatting, commits
├── writeups/                Everything that is written for school
│   ├── plan/                Project plan (Swedish): md, typst source, PDF
│   └── essay/               The final project essay
├── docs/
│   ├── STYLE.md             Rust style rules (S-…), imported from vincbro/wend
│   ├── PERFORMANCE.md       Hot-path performance rules (P-…), imported from vincbro/wend
│   └── ...                  Design notes, protocol spec, decisions    (planned)
├── crates/                  Rust workspace (may move to its own repo) (planned)
│   ├── atom-core/           Shared types: ShardHash, routing schema, wire/admin protocol, checksum tree
│   ├── atom-client/         Library for applications: local routing, leases, lock handshake, write guards
│   ├── atom-router/         Library for router authors: schema, leases, locks, shard-move orchestrator, admin API
│   ├── atom-cli/            CLI library + thin main.rs, binary `atdb`: register, extend, status, ...
│   └── atom-db/             Pure library facade; re-exports atom-client and atom-router behind features
├── bench/                   k6 scripts, result collection, graphs     (planned)
├── infra/                   docker-compose: PostgreSQL shards, router, API instances (planned)
├── results/                 Raw data, configs, versions of every run  (planned)
├── .claude/skills/          style-review, perf-review, project-review, commit
├── justfile                 Recipes: check, fmt, clippy, test, bench, dist, plan, ...
├── Cargo.toml               Workspace, shared dependencies and lint policy
├── clippy.toml  rustfmt.toml  deny.toml  taplo.toml  rust-toolchain.toml
└── .githooks/  .github/     commit-msg hook and CI
```

Directories marked *planned* do not exist yet.

## Code guidelines

All Rust follows [docs/STYLE.md](docs/STYLE.md) and [docs/PERFORMANCE.md](docs/PERFORMANCE.md), enforced where possible by `clippy.toml` and `just check`. See [CONTRIBUTING.md](CONTRIBUTING.md). Any change made for speed cites a benchmark (P-MEASURE).

## Stack

Rust, Axum, SQLx, PostgreSQL, k6, Docker, Typst (for the plan PDF).

License: MIT OR Apache-2.0 (see `LICENSE-MIT` and `LICENSE-APACHE`).

## Building the project plan

```sh
just plan
```
