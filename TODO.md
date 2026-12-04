# TODO

In order. Each step says why it sits where it does. The scope is the signed plan in
`writeups/plan/`: nothing here widens it, and anything marked **cut line** is the first
thing to drop if time runs out.

## Goal

The goal is the **code**: a working **push-based router**, to simplify large sharded systems by not
being limited by a router in the request path. Pull is the contrast: every request still
passes one shared component, as with a single database. Measured so far, on one database:
push matches single (12000 requests/s) and pull is one step lower (10000). That the pull
router becomes the limit as shards are added is still an extrapolation, so the scaling run
is what shows it. The comparison with Neki is an example for perspective, not a goal: keep
it short and spend no time on it that the code needs.

When the code and the data compete for time, the code wins: the measurements are there to
check and describe what was built. Deploying it is not important.

## Time

The work ends **2026-12-04**. Today is 2026-11-29, so five days remain, and the plan's
weeks 2 to 6 (reference system, shards, local routing, push, shard move) are still to do: the
crates are placeholders. So the order below is the shortest path from nothing to every number
the essay needs (`writeups/essay/data/results.yaml`), and the essay is written alongside, not after.

| Dates | Goal |
| --- | --- |
| Thu 19 to Sun 22 Nov | Steps 0 to 3: types, local routing, reference system, load test. Done. |
| Fri 27 to Sun 29 Nov | Steps 4 and 5 built: wire protocol, router, push and pull. Done. |
| Mon 30 Nov | Step 6 (strict TTL first) and the step 5 capacity runs, which need an idle machine, so they run overnight. |
| Tue 1 Dec | Steps 7 and 8 at the cut line (one coarse lock area, one comparison, no extra rounds). **Code freeze at the end of Tuesday.** |
| Wed 2 Dec | Step 9: the full runs and results. No new features. |
| Thu 3 to Fri 4 Dec | Step 10: essay, review, hand in. Text for finished steps is written as they finish. |

If a step runs over, take the time from the **cut line**, never from step 9 or 10.

Re-planned on 2026-11-29: steps 4 and 5 took the days the table gave to steps 4 to 6, so the code freeze moved from Monday to Tuesday and steps 6 to 8 start at the cut line.

## What each essay question needs

| Sub-question | Needs | Step |
| --- | --- | --- |
| 1. Capacity and latency, push vs pull vs single | all three systems and k6 | 2, 3, 5, 9 |
| 2. Router resource use per number of instances | router + N clients + resource sampling | 5, 9 |
| 3. Propagation time | push + ack + timing | 5, 9 |
| 4. Disconnected clients, stale routing | leases, reconnect with version | 6, 9 |
| 5. Availability when the router is down | strict and soft TTL | 6, 9 |
| 6. Version activation during a move | locks, checksum tree, move | 7, 8, 9 |
| 7. Neki, as an example only | reuses the scaling run and the routing microbenchmark | 9 |

---

## Focus now: finish the code

Added on 2026-12-02. These come before every unchecked step below, in this order.

- [x] **A. Move safety counts.** Count the writes held at a lock, the requests sent to a database that does not own the key, and lost writes, and report them from a move (fills `held_writes_max`, `wrong_shard_writes`, `lost_writes`). Step 8 ticks a wrong-shard counter that a search by name did not find: check the code first.
- [x] **B. Seed several databases.** `atom-api seed` fills one database with every row. Let it fill each database with only the rows of its own hash range, so push can run on 2 and 4 databases (needed for `scaling`).
- [ ] **C. `atdb` and `atom-db`.** Both are placeholders. `atdb register`, `split` and `status` against the router's admin address, as the README describes, and the `atom-db` facade as the front door. Publishing to crates.io stays out.

### Before the last test runs

Added on 2026-12-03. In this order, then everything is run once from the same frozen code.

- [x] **1. Fix the outage script.** `bench/outage.py` passes `args` to `wait_healthy`, which takes a list of URLs, so it crashes.
- [x] **2. Build B.** Scaling is kept. The plan's even and uneven load over several databases needs it too.
- [x] **3. The disconnect experiment and the YAML.** Cut one instance off during a move and count stale requests (sub-question 4). Save and fill the propagation and outage results. Measure `wait_s` and `clients`, or label them as derived.
- Scaling and a capped-router comparison are skipped (2026-12-03): the single-database runs carry the comparison, and the essay says scaling is unmeasured.
- [x] **4. Freeze the code.**
- [ ] **5. Run everything in one session** on an idle machine: no other containers, on AC power. Includes capacity and latency again if there is a night for it (they are from `d13821a`, before the lease check on writes), otherwise cite both commits.

- [x] **0. Foundations.** Everything else builds on these, and none of it needs a network.
  - [x] Workspace dependencies, each added in the same change that first uses it (cargo-deny and machete fail on unused ones): `thiserror` and `criterion` are in. Later: `anyhow` (atom-cli), `tokio`, `sqlx`, `axum`, `serde`, `rusqlite` (with `bundled`, atom-router).
  - [x] `atom-core` leaf types: `RouteHash` (a `u64`, the same value stored in every row, from a fixed, uniform function: FNV-1a plus the murmur3 finalizer, pinned by golden-value tests, so not std's `DefaultHasher`), the `RouteKey` trait, `DatabaseId` (assigned by the router, never reused), `Database`, `Range` (both ends included) and `Selector` (`Range` or `Customer`), `Version`.
  - [x] `atom-core`: the routing schema as one immutable value: `version`, `routes: Box<[Route]>` (sorted, each a `Range` and a `DatabaseId`, covering 0 to `u64::MAX` with no gap, no overlap and no equal neighbours), `overrides: HashMap<RouteHash, DatabaseId>` and `databases: Box<[Option<Database>]>` (index is the `DatabaseId`, `None` is a removed database). `lookup(hash)` is the override map, then a binary search over the routes, with no allocation (P-NO-ALLOC-HOT). Operations return a new schema: `assign(range, database)` (split and move), `set_override`, `clear_override`, `add_database`, `remove_database`. No vshard count and no `k`. `DatabaseId` wraps a `usize` for indexing, and is a `u32` on the wire and in the store.
  - [x] Tests: `validate` (used by `new` on untrusted parts, so every decoder refuses a corrupt schema with an error) and `check_invariants` (the same rules as a debug assertion at the end of every operation). Unit tests for each refusal (no routes, gap, overlap, empty route, short of the top, equal neighbours, unregistered database) and for `assign` at the edges. A fuzz test (`tests/schema_fuzz.rs`) applies 300 seeded sequences of random operations, compares every lookup with a naive painting model and checks that no hash is ever left without a registered database. Planting an off-by-one and a missing merge in `assign` made it fail on seed 1.
  - [x] Criterion benchmark of the lookup (`just bench`). Baseline: flat 512-entry array 2.4 ns, 4 runs 2.6 ns, 10 runs 3.7 ns, 64 runs 5.4 ns, 10 runs with 1024 overrides 11.8 ns on a miss and 8.0 ns on a hit. It fills `routing.local_lookup_ns` and is the P-MEASURE baseline for everything later. The `HashMap` probe, not the search, now dominates a lookup with overrides: the identity-hasher experiment is still open.
- [x] **1. Client routing and the atomic swap.** The data plane, still without a router. After 0 because it is the schema's first user, before the router because the router only has to send what the client can install.
  - [x] `atom-client`: hold the schema behind one atomic pointer (`arc-swap` or an equivalent, decided when it is added), install only a strictly newer version, return the installed version.
  - [x] Test: a reader never sees a new override with an old range table, and an older version is refused.
  - [x] Benchmark the install and the lookup under concurrent reads. Baseline (`just bench`, 1024 lookups per sample, 10 routes, no overrides): 11.2 ns per lookup alone, 11.7 ns with 3 other readers, 19.9 ns with 3 readers and an installer running flat out; one install 241 ns. A wait-free reader never blocks on the install, the rise is cache traffic.
- [x] **2. Reference system and test data.** The numbers every other system is compared with, so it is built before the sharded ones. It is also the plan's week 2.
  - [x] The API: Axum + SQLx, with `customers`, `vehicles` and `parking_sessions`, a `route_hash` column on every row and an index on it. One routing function behind a trait, so the reference, pull and push systems share everything else.
  - [x] Test-data generator: many customers, a skewed share of rows and traffic, a few hot customers, each customer on exactly one range. Deterministic with a seed.
  - [x] `infra/`: docker-compose with PostgreSQL shards, the router and the API instances, with the resources fixed and written down (fills `environment`). Pinned PostgreSQL version.
  - Built as `crates/atom-api` (`publish = false`; `serve` and `seed`). Seeding the default 100k customers takes about 8 s and gives 249 660 vehicles, 3 029 604 sessions and 385 MB. The compose limits (2 CPUs and 2 GB for the database, 2 CPUs and 1 GB for the API) go into `environment` in `results.yaml` once the final machine is fixed. Host port is 55432 because 5432 is taken on this machine.
- [x] **3. Load test and the first measurement.** The harness that all later steps measure with, so it comes before more features. A broken harness found on day 10 would cost a week.
  - [x] `bench/`: k6 script with a read and write mix, stepped load, warm-up, `runs_per_level` runs per level, databases reset between compared runs.
  - [x] A script that collects k6 output and CPU, memory, network and connections per component into `results/` as raw files, and writes the medians into `data/results.yaml`.
  - [x] Capacity (99 percent success, p95 under 250 ms) and latency at a fixed load for the single database. This is the first real figure in the essay.
  - Built as `bench/workload.js` (open model, 30 s warm-up, 15 percent writes, traffic skewed like the data), `bench/run.py` and `bench/report.py` (`just load`, `just report`). Single database, 5 runs per level: the first figures (capacity 7000 requests/s, p95 4.4 ms at 4000) were made with other containers running and are replaced by the idle-machine run in step 5 (capacity 12000, p95 1.1 ms). Capacity ends at the first failing rate: 8000 fails (median p95 253 ms) while 9000 passes (99 ms), because near the knee p95 swings between 54 and 429 ms from run to run, a source of error for the essay. The runs were made on an uncommitted tree (`meta.json` records the base commit only): re-run after the commit if the essay needs the exact commit. CPU in `samples.csv` is a percentage of one core.
- [x] **4. Wire protocol and the router skeleton.** The control plane needs messages before it needs behavior.
  - [x] `atom-core`: the messages of Appendix B (`Hello`, `Schema`, `Renew`, `Ack`, `Lock`, `LockConfirm`, `Unlock`) and a length-prefixed codec. Round-trip tests, and a decoder that returns an error on bad input, never a panic (S-PANICS).
  - [x] `atom-router`: the router as a library. No leader: it is a single instance (consensus is out of scope), and its state is its own SQLite file, not a table in a customer database. Storage is a `Store` trait, in-memory first and SQLite as the default. Holds the authoritative `Schema` from `atom-core` plus the database registry and a per-client record (version, lease, last renewal).
  - [x] Persist the registered databases, every schema version, the move journal and the audit log. Do not persist leases, connections or renewals: they are rebuilt from `Hello(version)`, and renewals never touch the disk.
  - [x] Order: write a new version to the store before sending it (a restart never reuses or lowers a version), journal "Unlock sent" before sending it, and abort a move that was in flight at a restart. Test each with a restart in the middle.
  - [x] A corrupt store makes the router refuse to start (decided). Test it.
  - [x] The audit log of every version and every ack, in the same store.
  - Built as `atom_core::wire` and the `atom-router` crate: `Router<S: Store>` over `MemoryStore` or `SqliteStore` (rusqlite, bundled). The registered databases are the directory inside every stored schema version, so ids are never reused and no separate table is needed. A move that had not sent its unlock is aborted by a restart. Hello, Renew, Ack and LockConfirm are handled by `Router::handle`. The schema is encoded once per version and every client gets the same shared frame, and acks are logged in batches of 256 (`just bench`: ack 45.5 µs to 0.78 µs, a client's frame 14.9 µs to 11 ns, so the router's cost per client stays small for the propagation and resource runs). Not done, because they belong to later steps: the TCP server and push (step 5), lease expiry and the reply to `Renew` (step 6), and the move orchestrator (step 8).
  - [x] Fix the remaining open design points in the README before coding them, so the essay and the code agree: the wire encoding, the lock timeout, and what a client does when `Unlock` carries a version it already has. Decided: hand-written length-prefixed binary (`atom_core::wire`, no serde), the timeout is carried in `Lock`, and an `Unlock` always releases its lock and is always acked, installing the schema only if newer.
- [ ] **5. Push and pull.** (The code is built: `Server` in `atom-router`, `Client` with `Mode::Push` and `Mode::Pull` in `atom-client`, the `Routed` pools in `atom-api`, and the `atom-router` and `atom-propagation` processes in `atom-lab`. Left: the measurement runs, and the multi-instance setup for the router resource runs.) The two systems the whole essay compares. After 4 because both use the protocol, and before leases because the first measurements don't need expiry.
  - [x] Push: persistent TCP connection per client, `Hello(version)` on connect, `Schema` pushed on every change, `Ack` after install.
  - [x] Pull: the same client and installer, but a version check against the router before every request. A switch in the client, not a second code base, so differences are attributable (essay, chapter 3).
  - [x] Measure capacity and latency for pull and push (fills `capacity`, `latency`). Re-run on 2026-12-01 for all three systems in one session, on an idle machine (every container outside the `atom` project stopped, on AC power), 8 rates (4000 and 7000 to 13000), 5 runs each, from the committed tree `d13821a`. Capacity: single **12000**, push **12000**, pull **10000** requests/s. Latency at 4000 requests/s, p50/p95/p99 ms: single 0.6/1.1/4.4, push 0.6/1.1/5.5, pull 0.7/1.6/7.8. Push costs nothing measurable against single, and pull's capacity is one step (1000 requests/s) lower, which is the cost of its version check; capacity is only measured in steps of 1000, so the share is somewhere between 8 and 25 percent. The first runs the same day (single 7000, push and pull at least 9000) were made with 20 unrelated containers running and are kept in `results/earlier/` as a measure of the error from background load: the machine must be idle for every run in step 9.
  - [x] Microbenchmark of one version check against the router (fills `routing.pull_check_ms`). `just bench`: 27 µs per check over loopback against 81 ns for a push lookup (11 ns without the async runtime).
  - [x] Router resource use at 2, 4, 8 and 16 instances at 70 percent of capacity, for both models (fills `router_resources`). Done on 2026-12-02 (`results/resources/`): push 0.0 to 0.1 percent of a core, pull 20 to 28. The machine was not idle, so latency from these runs is not usable.
  - [ ] Propagation time at 4, 16 and 64 instances, p50, p95 and max, measured from the router's send to the last ack (fills `propagation`). 64 instances can be many light clients in one process, which the essay must say. The harness is built (`atom-propagation`); first look, 300 runs each over loopback: p50 106 µs at 4 instances, 171 µs at 16 and 518 µs at 64. The final numbers come from the step 9 runs.
- [ ] **6. Leases, heartbeat and outages.** (The code is built: `Lease` and `Policy` in `atom-client`, renew, reconnect, `--lease` in `atom-api`, and `tests/leases.rs` kills and restarts a router. The outage harness is built, `just outage`; left: the final runs for `ttl` and `outage_seconds`, and the client-kill experiment.) Sub-questions 4 and 5. After push works because a lease is a property of a pushed schema.
  - [x] A per-client TTL on every `Schema`, refreshed by any schema and by `Renew`. The router tracks `last_renewal + TTL + margin` per client.
  - [x] Client: strict TTL (stop serving when the lease runs out) and soft TTL (keep serving ranges that are not being moved) behind one setting.
  - [x] Reconnect: the client sends its version, and gets a new schema only if it is behind.
  - [ ] Experiments: kill the router for `outage_seconds` and record the success share for pull, push strict and push soft, and the recovery time. Kill a client during a routing change and record whether stale routing data was used after the lease ran out (fills `ttl`, `outage_seconds`).
- [x] **7. Range locks and write guards.** (Built: `Guard` in `atom-client`, `Client::write`, the `Lock` and `Unlock` handling, and `begin_move`, `lock`, `wait_confirmed` and `unlock` on the `Server`. The API takes its writes through the guard: `Pools::writing`, with a PostgreSQL test in `atom-api/tests/api.rs` that a write waits for a lock and a read does not.) The client side of the shard move. After leases because a lock has a lease of its own.
  - [x] `atom-client`: a lock state next to the schema, not inside it, so installing a schema never rebuilds it. A `Lock` records what is locked and why, and several can be active at once. What a lock covers (a single cell or a range of cells of a fixed grid of the hash space, rounded outward, or exact ranges) is decided at the start of this step. The write guard (`atom.write(&customer)`) counts itself in-flight for the area it falls in first and checks the held flag second, then looks up its route. A lock sets the flag first and waits for the count to reach zero second, all sequentially consistent. A write that waited looks its route up again after waking, so it lands on the new owner. Reads are never blocked. A customer move locks the area its hash falls in.
  - [x] The lock handshake: `Lock(range)`, hold new writes, drain in-flight, `LockConfirm`. `Unlock(schema)` always carries a new schema. Auto-unlock with the old schema after the lock timeout.
  - [x] Tests: a stress test (or loom) that no write slips past a drain, a write held at a lock lands on the new owner, a drained lock confirms only when in-flight is zero, a timeout unlocks and the move aborts, two overlapping selectors are never in flight together.
- [ ] **8. Checksum tree and the shard move.** (The code is built at the cut line: `checksum` in `atom-core`, `Mover` in `atom-router` over a `Data` trait with `MemoryData`, and `tests/shard_move.rs` over TCP. Also built: `PgData` in `atom-api` for the three tables, the `--admin` and `--spare` flags of `atom-router`, the `db-b` compose service and `just move`. Left: the `move` numbers, which need the step 9 runs.) Sub-question 6, and the riskiest step, so it gets the most time and its own freeze date.
  - [x] `atom-core`: checksum tree over a hash range, with buckets by hash value, not by position, so a row that exists on one side only produces a differing bucket. Compare, descend into mismatching chunks, list the differing rows.
  - [x] `atom-router`: the move orchestrator with the steps of the design: provision B, baseline copy, convergence rounds, lock, final comparison (abort if it still differs), unlock with the new schema, wait for acks or expired leases, prune. Every transition goes into the log.
  - [x] Data movement and provisioning behind traits (the README says storage and data movement are plugged in), with a PostgreSQL implementation and a Docker container for the target database.
  - [x] Safety check: range checksums between source and target after the move, and a counter of requests that were routed to a shard that does not own the key. This is the correctness criterion for every run.
  - [x] Tests in-process first (fake databases), then one run against real PostgreSQL. A move while a new version is still spreading, and a client that dies mid-move.
  - [ ] Record the per-step times, the lock length, the held writes, lost and wrong-shard writes (fills `move`).
  - **Cut line:** the continuously converging rounds beyond two, and removing the row copy from the critical path. A move that copies, locks, compares once and switches still answers the question.
- [ ] **9. Full runs and results.** No feature work from here.
  - [ ] Run every experiment in the plan against the frozen code, `runs_per_level` times each, from a clean database state: capacity and latency, rising rate without routing changes, more instances, propagation, disconnect/reconnect/stale, change while a client or router is down, move while a version spreads, even and skewed load over several databases.
  - [ ] The scaling run: push capacity at 1, 2 and 4 databases (fills `scaling`), to show that push is not limited by a router as shards are added. Scaling efficiency is the figure that is comparable across hardware, and the Neki example reuses it.
  - [ ] Keep raw data, configs, scripts, the pinned versions and the commit id under `results/`, so the experiments can be repeated. Fill Appendix C and the commit ids in Appendix A.
  - [ ] Graphs from `data/results.yaml` by rebuilding the essay (`just essay`). Nothing is typed by hand.
- [ ] **10. Essay and hand-in.** Written as the steps above finish, not at the end. The chapters and the `todo[...]` boxes already say what each one needs.
  - [ ] Replace each `todo[...]` in chapters 4, 5, 7 and 8 with text that states what the measurements show, one value per sub-question. Compare the code examples and the Appendix B messages with the code that was built (`atdb` examples in particular).
  - [ ] Chapter 6 (Neki and Citus as examples, kept short) from `data/baseline.yaml` and the scaling run. Check the 6.13 versus 6.06 ms note in `baseline.yaml` against the source.
  - [ ] Sources of error from the real runs: noise between runs, warm-up, k6 limits, the single machine, many clients in one process.
  - [ ] Review pass of method, results, conclusions and error sources (the plan's week 10), then `just essay` and hand in the PDF.
- [ ] **Documentation book** (added 2026-11-29, outside the signed plan, so the first thing to drop if time runs out). `docs/` is an mdBook, published to GitHub Pages by `.github/workflows/docs.yml`. Each step adds its chapter in the same change that builds it: push and pull (5) need the router server and the client connection documented, leases (6), range locks in the client (7) and the shard move (8) each replace a row of `docs/src/status.md`. Needs the repository setting Pages > Source = GitHub Actions once.
- [ ] **Throughout.** `just check` is green at every commit. Each speedup claims a benchmark in its commit body (P-MEASURE). Run `review` on every step before it counts as done. Commits follow `code-standards/COMMITS.md` S-COMMITS.

## Cut line, in order

If the code freeze is at risk, drop from the bottom of this list. Each item is a reduction, not a change of question.

1. Publishing to crates.io beyond the placeholders.
2. A fine lock grid. If locks start as one coarse area, a finer one is a later refinement and needs no change to the schema.
3. 64 propagation instances as separate processes. Light clients in one process, with the limitation written down.
4. Soft TTL as a separate experiment, if only one TTL variant fits. Strict TTL alone still answers sub-question 5, and the essay says soft is untested.
5. Convergence rounds in the move (see step 8).

Never cut: the three systems (2, 5), the safety invariant check (8), the repeated runs (9) and the essay (10).

## Decisions made

- No leader: the router is a single instance with its own SQLite file behind a `Store` trait. A corrupt store refuses to start.
- The schema is a sorted array of routes (a range and a database), found by binary search, not a flat array indexed by the top bits and not modulo. Ranges can be cut at any hash, so a database can have any share. A route stores both ends, and the constructor enforces that they line up.
- No `k`, no vshard count, no growth step: a split is `assign`. The "virtual shard" of the plan is a range.
- Invariants are one `validate` used two ways: an error on untrusted input in every build, and a debug assertion after every operation. A fuzz test with a naive model checks the behavior.
- Locks live outside the immutable schema. Their granularity is open (step 7).

## Open questions for you

1. Is the dates table realistic for you? If steps 0 to 3 take more than the first four days, the cut line starts to apply.
2. 64 propagation instances as in-process light clients: acceptable, as long as the essay says so?
3. Is the plan's "Docker container for the target database" enough provisioning, or does the router also need to start the databases itself?

## Growth runs

- [ ] `just overnight --only grow ceiling` on an idle machine, plugged in: push and pull with 1, 2
      and 4 API and database pairs, the API held to 0.5 core, then 4 pairs with the router held to
      0.25 core. Tables land in `results/grow/summary.md` and `results/grow-capped/summary.md`.
