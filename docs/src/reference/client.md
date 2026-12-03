# The client

`atom-client` is what an application links. It holds the installed routing schema, the lookup against it, and the connection to the router in **push** or **pull** mode. Leases and the write guard are not built yet; see [Status and roadmap](../status.md).

## The connection

```rust,ignore
use std::num::NonZeroUsize;
use atom_client::{Client, Mode};

// Push: one connection the router writes every new schema to.
let client = Client::connect("router:7000", Mode::Push).await?;

// Pull: a check against the router before every lookup, over a pool of connections.
let client = Client::connect(
    "router:7000",
    Mode::Pull { connections: NonZeroUsize::new(16).unwrap() },
).await?;

let database = client.lookup(hash).await?;
```

The two modes differ in **one thing**: when the client learns of a new schema. The router, the messages, the installer and the lookup are shared, so a difference in a measurement is that one thing.

| | Push | Pull |
| --- | --- | --- |
| Connects with | `Hello`, so it is registered for pushes | `Check`, so it is not |
| `lookup` | Answers from the local schema | Sends `Check(version)` first, installs the schema if the router sends one, then answers |
| A new schema arrives | A task reads it, installs it and sends an `Ack` | With the next `lookup` |
| Connections | One | A pool, used round robin; a check holds one for its round trip |

A pull check allocates nothing once its connection is warm. Measured with `just bench` against a router on the loopback interface, a push lookup took 81 ns and a pull version check 27 µs. The first includes the async runtime's own cost; the bare local lookup is 11 ns. A real network adds its latency to every pull check.

## Leases

Every `Schema` carries a lease of `ttl_ms`. A push client counts a pushed schema's lease from the moment it arrives, which is later than the router counts it by the time the schema travelled, so the router's `margin_ms` has to cover that. It sends `Renew` three times per lease, and the router answers `Current`. A renewal is counted from when the client **sent** it, which is never later than the router counts it from. A late answer never shortens a lease that a newer one extended.

When the lease runs out, `Mode::Push { policy }` decides:

- `Policy::Strict`: `lookup` fails with `LeaseExpired` until the router has been heard from again.
- `Policy::Soft`: `lookup` keeps answering from the schema held. `is_leased()` still says the lease is over.

Under either policy `write` needs a running lease, and checks it again after waiting at a lock: the router stops waiting for a client once its lease ends, so a move may be going on without it.

A push client whose connection ends turns `is_connected()` false and tries to reach the router every 100 ms. It says `Hello` with the version it holds, so the router sends a schema only if the client is behind, and then `Renew`, whose answer brings the lease back. A pull client has no lease: when the router is down its check fails and so does the lookup. `atom-api serve --lease strict|soft` picks the policy.

## Range locks and the write guard

The lock grid is the one the schema names: `2^lock_bits` equal cells, and the cell of a hash is its top `lock_bits` bits. A lock covers a cell or a run of cells, so a range is rounded outward. The client keeps the locks in a `Guard` next to the schema, so installing a schema never rebuilds them.

`Client::write(hash)` is the write guard. It counts the write in flight for its cell first and checks the cell's held flag second. A lock sets the flag first and waits for the count to reach zero second. All of it is sequentially consistent, since with a weaker order a write could count itself after the drain looked and still see the flag clear. A write that finds its cell held takes its count back and waits for the unlock, and only then looks the database up, so it lands on the owner the unlock named. The `Write` it returns holds the count until it is dropped. Reads (`lookup`) never wait.

The handshake, for a push client:

1. `Lock`: the client holds the area, starts a timer of `timeout_ms`, waits for the writes in flight there to finish and sends `LockConfirm`.
2. `Unlock`: the client installs the schema it carries, **then** releases the lock, so a write that waited sees the new owner, and sends `Released` with the number of writes that waited, then `Ack`.
3. If no `Unlock` comes within the timeout, the client lets the lock go and keeps the schema it has. The router aborts the move.

A client that connects while a move is locked is sent the `Lock` ahead of the schema, and `connect` returns with the area already held.

A pull client takes no part in locks: the router does not know it is there, so it is never sent a `Lock`. The experiments that move a shard run on push clients.

A write in a cell with no lock costs one increment and one load: `Client::write` measured 130 ns against 112 ns for `lookup`, both including the async runtime (`just bench`, `write/push_no_lock`).

## Routing

`Routing` is the local part, and `Client::routing()` gives the one a client keeps current.

`Routing` holds the schema behind **one atomic pointer**.

```rust,ignore
use atom_client::Routing;
use atom_core::{RouteHash, Version};

let routing = Routing::new(schema);

// The hot path: no allocation, no lock.
let database = routing.lookup(hash);

// A newer schema arrives from the router.
let installed: Version = routing.install(newer_schema)?;
```

| Call | What it does |
| --- | --- |
| `lookup(hash)` | The database the hash lives on, in the installed schema. |
| `version()` | The installed version. |
| `snapshot()` | The installed schema, for a caller that needs several answers from one version. |
| `install(schema)` | Installs the schema **only if its version is strictly newer**, and returns the version now installed. An older or equal version is refused with `NotNewer`. |

## What it promises

- A lookup reads the pointer once and answers from that schema alone, so it **never sees a new override next to an old route table**.
- A lookup **never waits for an install**: a reader does not block while the schema is replaced.
- The installed version **never goes down**. Concurrent installs are safe, because the newer-than check and the swap are one step: a slow older schema never replaces a newer one.

A test checks both promises with readers running while an installer runs, and a property test checks them against a model.

## What it costs

Measured with `just bench` (1024 lookups per sample, 10 routes, no overrides):

| Case | Per lookup |
| --- | --- |
| Alone | 11.2 ns |
| With 3 other readers | 11.7 ns |
| With 3 readers and an installer running flat out | 19.9 ns |

One install takes 241 ns. A reader never waits for it; the rise is cache traffic.
