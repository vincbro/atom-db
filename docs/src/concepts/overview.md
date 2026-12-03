# How it fits together

Atom has three kinds of parts.

```text
        control plane                         data plane

   +----------------+   schema, locks    +------------------+
   |     router     | -----------------> |  app instance 1  | ---+
   |  (one process) | <----------------- |  (atom-client)   |    |   +------------+
   +----------------+   hello, ack       +------------------+    +-> | PostgreSQL |
          |                                                      |   |  shard A   |
          v                              +------------------+    |   +------------+
   +----------------+                    |  app instance 2  | ---+
   |  router store  |                    |  (atom-client)   |    |   +------------+
   |  (SQLite file) |                    +------------------+    +-> | PostgreSQL |
   +----------------+                                                |  shard B   |
                                                                     +------------+
```

- **Application instances** serve requests. Each holds the current routing schema in memory and looks a customer up in it. This is the *data plane*, and it is the part that has to be fast.
- **The router** is a single process. It holds the authoritative schema and tells instances when it changes. This is the *control plane*. There is no leader and no consensus: if the router is down, instances keep serving from the schema they hold (see [leases](#leases)).
- **The databases** are ordinary PostgreSQL servers. Atom does not sit between the application and PostgreSQL: the application opens its own connections and uses the database the schema names.

## One request

1. The application hashes the customer id into a [route hash](route-hash.md).
2. It looks the hash up in the installed schema and gets a database id.
3. It runs its query on that database.

Nothing in these steps allocates or blocks, and the router is not involved. See [the client](../reference/client.md).

## One change

A change is a new schema version with a higher number. The router writes the new version to its store, then sends it. Each instance installs it and answers with an `Ack`. Moving data between databases adds a lock (see [range locks](range-locks.md)) around the moment the schema flips.

## Push, pull and single

The project compares three ways to run this:

- **Single:** one database, no routing. The baseline.
- **Pull:** the instance checks the schema version against the router before every request.
- **Push:** the router keeps a connection to each instance and sends every change as it happens. Requests use only the local copy.

All three are built; only *single* has its first measurement so far. See [the client](../reference/client.md) for the difference in code, and [Running push and pull](../guides/push-and-pull.md) to run them.

## Leases

Every schema the router sends carries a **time to live** for that client. A client that has not heard from the router for that long must stop trusting its schema, either completely (strict) or for writes, while still answering reads (soft). The router counts a client as unable to use its old schema once `last renewal + lease + margin` has passed, and only then deletes data from the old place.

The router stores no leases: after a restart each client says `Hello` with the version it holds, and the leases start again. Leases are not built yet; the router keeps the time of each renewal and can compute the end of a lease (`Router::lease_end_ms`), but nothing acts on it.
