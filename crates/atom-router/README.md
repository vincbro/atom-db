# atom-router

Router library for atom-db: schema, leases, locks and shard moves. Depend on atom-db instead.

Part of [atom-db](https://github.com/vincbro/atom-db).

This is an early release that is under development. It holds the authoritative routing schema, the per-client records, and a journal of shard moves, behind a `Store` trait with an in-memory and a SQLite implementation. The network layer, leases and the shard-move orchestrator are not written yet.
