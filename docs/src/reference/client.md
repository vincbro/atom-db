# The client

`atom-client` is what an application links. Today it holds one thing: the installed routing schema, and the lookup against it. Leases, the connection to the router, and the write guard are not built yet; see [Status and roadmap](../status.md).

## Routing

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
