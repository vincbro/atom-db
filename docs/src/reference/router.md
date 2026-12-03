# The router

`atom-router` is the router as a library. It is one instance: there is no leader and no election, because consensus is out of scope. What it does not hold in memory it keeps in a [store](#stores).

The `Router` itself does no network I/O: it takes decoded messages and returns frames. The [`Server`](#the-server) puts it on a TCP socket.

## State

| What | Kept where |
| --- | --- |
| Every schema version, which includes the **database registry** | The store |
| The journal of shard moves | The store |
| The audit log of versions, acks and move steps | The store |
| Which clients are connected, the version each holds and when each last renewed | Memory only |
| Which clients have confirmed a lock | Memory only |

Leases, connections and renewals are **not stored**: they are rebuilt from `Hello(version)` after a restart, and a renewal never touches the disk.

The registered databases are the directory inside every schema version, so there is no separate table, and a database id is never reused.

## Starting

```rust,ignore
use atom_router::{Config, Router, SqliteStore};

let config = Config { ttl_ms: 5_000, margin_ms: 500 };

// The first time: an empty store and a first schema.
let router = Router::init(SqliteStore::open(path)?, first_schema, config, now_ms)?;

// Every time after: whatever the store holds.
let router = Router::open(SqliteStore::open(path)?, config, now_ms)?;
```

- `init` refuses a store that already holds a router.
- `open` refuses a store that holds none. **A store that cannot be read is an error and never an empty router**, because an empty router would forget every database and version. A damaged schema, a schema filed under another version, or a file that is not a database all stop it from starting.
- On `open`, a move that had **not sent its unlock** is aborted, because the clients that held its lock have timed out. A move that had sent it stays, for the orchestrator to finish.

Time is passed in as `now_ms` on every call, so a test decides what the clock says.

## Changing the schema

```rust,ignore
let next = router.schema().assign(range, database, router.next_version())?;
router.install(next, now_ms)?;
```

`install` accepts only a version strictly above the current one. **The version is written to the store before it becomes the current schema**, so a restart never reuses or lowers a version, and a write that fails changes nothing.

## Clients

| Call | What it does |
| --- | --- |
| `hello(client, version, now)` | Records the client. Returns the schema frame if the client is behind, and an error if it claims a version the router does not have. |
| `renew(client, now)` | Records the renewal time. |
| `ack(client, version, now)` | Records the version the client holds and logs the ack. |
| `check(version)` | The answer to a pull client's version check: the schema frame if it is behind and the shared `Current` frame if not. It changes nothing and the client is not remembered. |
| `disconnect(client, now)` | Marks a client whose connection ended. It is still waited for until its lease ends. |
| `expire(now)` and `next_expiry_ms()` | Forget the disconnected clients whose lease has ended, and say when the next one does. |
| `schema_for(client, now)` | The current schema for a client, which gets a new lease with it. |
| `clients_behind()` | The clients that have not got the current version, for a push. |
| `lease_end_ms(client)` | Last renewal plus the lease plus the margin: when the client can surely no longer use its old schema. |
| `handle(client, message, now)` | The same calls for a decoded `Hello`, `Check`, `Renew`, `Ack`, `LockConfirm` or `Released`. A message only the router sends is refused. |

A schema reply is a [`Frame`](#frames): the schema **encoded once per version**, shared by every client that gets it. Sending to N clients costs N reference-count bumps and no encoding. Measured with `just bench` on a schema of 64 routes and 1024 overrides, one client's frame went from 14.9 µs (clone and encode) to 11 ns.

An ack is logged in a **batch**. It waits in memory until 256 are waiting or something else is written, and is then written in one transaction, since a client does not wait for its ack to be on disk. An ack went from 45.5 µs to 0.78 µs, amortised over a batch. The cost is that a crash can lose the last few ack lines of the audit log; versions and move steps are never delayed.

### Frames

`Frame` is `Arc<[u8]>`. To read one, `Message::decode(&frame)`. The router sends the same frame to every client.

## The server

`Server` is the router on a TCP socket, with one task per connection.

```rust,ignore
use std::sync::Arc;
use atom_router::Server;
use tokio::net::TcpListener;

let server = Arc::new(Server::new(router));
let listener = TcpListener::bind("0.0.0.0:7000").await?;
let running = Arc::clone(&server);
tokio::spawn(async move { running.serve(listener).await });

// later: make a new version current and hand it to every push client
let sent = server.install(next_schema)?;
let took = server.wait_until_acked(sent).await;
```

- A client that says `Hello` is **registered for pushes**: every schema `install` makes current is handed to its connection, which writes the same shared frame without being asked. A client that only sends `Check` is never pushed to, so push and pull use the same server.
- The router sits behind **one mutex**, held for a few nanoseconds and never across an `.await`.
- `wait_until_acked(sent)` waits until every registered client has acked the current version, and returns the time since `sent`: the *propagation time*. It measures from the moment the schema was handed to the connections to the moment the last ack was handled.
- A connection that ends, or sends bytes that are not a message, ends only itself: the server stops pushing to it, keeps its record until its lease ends and goes on.

## Moves

A move holds an area of the lock grid, and each step is written to the store before it is acted on.

| Call | What it does |
| --- | --- |
| `begin_move(area, reason, now)` | Starts a move and returns its record, with the lock to send. Refused while another move holds any part of the area. |
| `advance_move(id, step, now)` | Goes to the next step, or aborts. A move only goes forward: `Copying`, `Locked`, `UnlockSent`, `Done`, with `Aborted` possible before `UnlockSent`. |
| `unlock(id, schema, now)` | Ends a lock by switching to a new schema. |
| `lock_confirmed(client, id)` and `confirmations(id)` | Count the clients that hold the lock. |
| `lock_frame(id, timeout)` and `held_locks()` | The `Lock` message, and those of the moves locked now, which a connecting client is sent. |
| `held_writes(id)` | The writes the clients said had waited at the lock. |

`unlock` is the one step with an order that matters: it encodes the unlock, **stores the new version**, then **journals `UnlockSent`**, and only then returns the frame to send. A restart between the last two leaves the new version in force and the move aborted, which the data checksums already allow.

## The audit log

Every schema version, every ack and every move step is logged, with the time the router was given. `Router::audit()` returns it oldest first, after writing any acks that were waiting.

## Stores

A store keeps what must survive a restart. It is a trait, so the router does not care where.

| Method | Contract |
| --- | --- |
| `latest_schema()` | The newest schema, or `None` for a store that was never written. A schema that cannot be read is an error, never `None`. |
| `latest_version()` | The newest version, without reading the schema. |
| `put_schema(schema, at)` | Stores a new version above every stored one, and logs it **in the same write**. |
| `put_move(record, at)` | Replaces the record of a move and logs the step in the same write. |
| `moves()` | Every journaled move, oldest first. |
| `append_audit(entries)` | Adds lines to the log in one write. |
| `audit()` | The whole log, oldest first. |

- **`MemoryStore`** keeps everything in memory, for tests and runs where the router need not survive a restart.
- **`SqliteStore`** is the default: the router's own SQLite file, not a table in a customer database, which would tie the router to a database it moves data in. It runs in WAL mode with `synchronous = FULL`, and every write is one transaction that is on disk when it returns. Tables: `schemas` (the version and the wire bytes of the schema), `moves` and `audit`.

## Checked as it runs

The router states its invariants in its documentation and checks them after every call in a debug build, failed calls included: the schema is the newest version in the store, no client is ahead of the router, no two active moves overlap, and the moves in memory are the moves in the store. A fuzz test drives random sequences of calls, with restarts in the middle, against a plain model.

The server checks its own invariant the same way: every client registered for pushes has a record in the router. A second fuzz test drives it over real TCP with light fake clients that connect, drop, and ack, against a model that counts who is registered and which version everyone holds. `atom-db` adds a property test with real push and pull clients: a push client has the new version once its ack is in, a pull client after its next lookup, and no client ever goes backwards.
