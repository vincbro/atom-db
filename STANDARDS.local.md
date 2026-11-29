# Project standards

What is specific to this project. The shared rules are in `code-standards/`. Where this file disagrees with them, this file wins.

## Commands

- **Gate** (must pass before any change is done): `just check`
- **Commit-message check** (takes a message file): `just commit-msg <file>`
- **Fuzz cases** (S-INVARIANTS): the property tests in `src/*/fuzz.rs` run proptest's default 256 cases in the gate. For the full run: `PROPTEST_CASES=10000 cargo test -p atom-core fuzz`. A failing case proptest saves to `crates/atom-core/proptest-regressions/` is committed.
- **Benchmarks** (for P-MEASURE): `cargo bench -p atom-core` (`crates/atom-core/benches/lookup.rs`) and `cargo bench -p atom-router` (`crates/atom-router/benches/router.rs`: one ack and one client's schema frame, on a SQLite file with 64 clients and a 64-route, 1024-override schema)

## Hot paths

The code that runs per request. `PERFORMANCE.md` rules about hot paths apply to these and what they call. Performance is also what the thesis measures, so the prototype's own overhead must stay low enough that the results show the architecture's cost.

- The local routing lookup: `Schema::lookup` (customer override, then a binary search over the routes).
- The range-lock check on the write path: `LockTable::holder` and the client's per-cell held and in-flight state.
- Request handling in `atom-client`.
- Installing a new routing schema (an atomic pointer swap).
- The router's control-plane handling of renewals, acks and pushes, since its cost per client is a measured result.

Everything else (startup, shard moves, checksum-tree builds, the CLI) can allocate and copy freely.

## Overrides

- P-NO-ALLOC-HOT: the HTTP and database layers are excepted. A routed request, a lock check and a schema install allocate nothing on the lookup itself once the service has started.
