# Atom

Atom spreads one application's data over several PostgreSQL databases (shards) without a proxy in the request path. Every application instance holds a copy of the **routing schema**, a small table that says which database a customer's rows live on. A request is routed by looking its customer up in that local copy, so about 99 percent of requests never touch the router.

A separate **router** owns the authoritative schema. It changes the schema when a database is added, a range is split or a customer is moved, and it makes sure every application instance has the new version before data is deleted from the old place.

Atom is a degree project. It exists to answer one question, and the numbers that answer it come from this code:

> What does it cost, and what does it risk, to keep the routing schema in every application instance and push changes to them, compared with asking a router on every request, or not sharding at all?

## What is in the repository

| Crate | Role |
| --- | --- |
| `atom-core` | Shared types with no I/O: the route hash, the routing schema, range locks and the wire protocol. |
| `atom-client` | What an application links: the installed schema and local routing. |
| `atom-router` | The router: the authoritative schema, per-client records, the shard-move journal and the stores that keep them. |
| `atom-api` | The reference system the experiments run against: a parking API over one database, or over the database the routing schema names. Not published. |
| `atom-lab` | The processes the experiments run: the router (`atom-router`) and the propagation measurement (`atom-propagation`). Not published. |
| `atom-cli` | The `atdb` operator tool. Still a placeholder. |
| `atom-db` | The facade a user adds as one dependency. Still a placeholder. |

## How to read this book

- **Concepts** explains the ideas: the hash, the schema and the locks. Read it first.
- **Reference** is exact: the bytes on the wire, and what each call of the router and the client promises.
- **Guides** are tasks: running the reference system, load testing, and working on the code.
- **Status and roadmap** says what is built and what is not. Every chapter describes only what exists, and says so where a design is not built yet.

The design this book follows is the one in the repository's [README](https://github.com/vincbro/atom-db/blob/main/README.md). The measurements are in the project's essay, under `writeups/essay/`.
