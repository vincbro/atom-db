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

A push client whose connection ends keeps serving from the schema it holds, and `is_connected()` turns false. What a client should do then is the lease design, which is not built yet.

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
