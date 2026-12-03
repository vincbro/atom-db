#import "../lib.typ": *

= System design <ch-design>

This chapter describes how Atom is built. It is the design that the measurements in @ch-results put to the test.

== Overview

The system has two planes (@fig-architecture). The *data plane* is the path of ordinary requests: the client calls an API instance, the instance looks up the right database in its local routing table and sends the query there. The *control plane* is the router's persistent TCP connections to every API instance. Routing changes, locks and acknowledgements travel there, but never ordinary requests.

#figure(
  {
    set text(size: 10pt)
    grid(
      columns: (1fr, auto, 1.6fr, auto, 1.3fr),
      column-gutter: 6pt,
      row-gutter: 6pt,
      align: center + horizon,
      node[Client], arrow, node(stroke: 1.2pt + accent)[API instance \ #text(size: 8.5pt)[local routing table]], arrow,
      stack(spacing: 5pt, node[PostgreSQL A], node[PostgreSQL B], node[PostgreSQL C]),
      [], [], text(size: 9pt, fill: luma(90))[#sym.arrow.t.b persistent TCP connections (control plane)], [], [],
      [], [], node(fill: luma(236))[Router \ #text(size: 8.5pt)[control service]], [], [],
    )
  },
  caption: [The data plane (client, API instance, database) never passes the router. The router sits to the side and talks to each instance over the control plane.],
) <fig-architecture>

The pull model uses the same routing table and installation code, but the instance asks the router for the routing version before every request. The push model does not ask at all during ordinary requests. Because everything except the way routing data is distributed is shared, differences in the results can be attributed to exactly that.

== Two-layer routing

A shared function turns the customer id into a fixed-width hash value, the `RouteHash`. The same value is stored in every row, which lets a region of the hash space be copied and verified with an indexed range. The hash space is divided into ranges, each held by one database, and a range can be cut at any hash. This builds on the ideas of consistent hashing @karger-1997. A range is the virtual shard of the plan: it can be split and moved without touching the shard key or a row, and a database can hold as large or small a share as it suits.

Lookup happens in two layers:

+ *Layer one, customer overrides:* a hash table from `RouteHash` to database. If it hits, that database is used.
+ *Layer two, ranges:* a sorted array of ranges, each pointing to a physical database. A binary search finds the range that holds the hash.

The first lookup takes constant time and the second logarithmic time in the number of ranges. Each request needs one hash computation, one table lookup and one binary search. The whole table, with its version number, both layers and the directory of databases, is an immutable structure that is replaced with a single atomic pointer swap. Every request therefore sees a consistent version, and an installation can never show a new override together with an old range table. Locks are not part of this structure, since a lock changes without a new version and is undone by a timeout. Each instance keeps them next to the table, so installing a new table never has to rebuild them.

A customer is not bound to its range. The range only says where the customer lives by default. A single customer that loads its database too hard can be moved out with an override.

== Leases, heartbeats and locks <sec-leases>

Every routing table the router sends to an instance carries a lease, a time to live (TTL) that is separate for each client. Every new table renews the lease, and the instance also asks for a renewal three times per lease over the TCP connection. This is the router's heartbeat: it sees which connections are alive. The lease gives a safe bound for disconnected instances. After the last renewal plus the lease time and a margin, the router can count on the instance no longer writing with its old table @gray-cheriton-1989. The router therefore keeps waiting for an instance whose connection has dropped until that moment.

Locks are range-based. The hash space is divided into a grid of equal cells, 1,024 in the experiments, and a lock covers the cells that a range touches, so everything else continues. The router sends a lock, each instance stops accepting new writes to the cells, lets in-flight writes finish and replies with a confirmation. When the work is done, the router sends an unlock, which always contains a new routing table. Reads are never blocked. A write that waited for the lock looks up its route after it wakes, so that it lands on the new owner. An instance that connects or reconnects during a lock is sent the lock before it can serve. The lock has a time limit of its own: if no unlock arrives in time, the instance releases it and keeps the old table, and the router aborts the move. Locks reach push instances only, so a move is not safe while pull instances write.

When the lease has run out, an instance can behave in two ways. With *strict TTL* it stops serving requests. With *soft TTL* it keeps answering reads from the table it holds, but refuses writes, since an instance that cannot reach the router cannot know what is being moved. A write checks the lease again after waiting at a lock. Soft TTL thus keeps reads available during an outage at the price of possibly stale reads.

== Shard moves with checksum trees <sec-move>

A shard move should not have to stop writes during the copy. One alternative would be to let every client record its writes and send them to the router at the lock. That works poorly: the clients' logs have no common order, so an older write can be applied on top of a newer one, and if a client dies its log is lost. Atom therefore compares the source and target databases themselves, with a checksum tree @merkle-1987, and the clients do not need to record anything.

The move of a range, for example the upper half of the hash space from database A to an empty database B registered at the router, proceeds as follows:

+ *Copy:* the rows of the range are read from A and written to B. Writes continue to A in the meantime.
+ *Lock:* the router locks the range. When all instances have confirmed, A has no in-flight writes to the range.
+ *Comparison:* the range is read from both databases and their checksum trees are compared. If they differ, the differing rows are copied or deleted in B and both are read and compared once more. If they still differ, the move is aborted. It is also aborted if the comparison outlasts the time limit of the lock.
+ *Unlock:* the router sends an unlock with the new table, in which the range points to B. The instances acknowledge the new version.
+ *Prune:* only when all instances have acknowledged, or the leases of those that disconnected have run out, is the range deleted from A. If an instance does not acknowledge in time, A keeps its rows.

A row is represented by its hash, its key and a digest of its columns. The trees divide the rows into buckets by hash value and not by position, so a row that exists on only one side changes only its own bucket, and no tombstones are needed for deletes. The write lock holds from step 2 until the unlock in step 4. Its length is determined mainly by the size of the range, because each comparison reads all of it. Repeated convergence rounds before the lock were planned but are not built.

The safety invariant is that no acknowledged write may be lost or end up on the wrong shard. The comparison checks that the two databases are equal at the switch. Before pruning, the router compares A with what it held at that comparison, counts every row added, changed or removed since, and leaves added and changed rows in A. The count is of rows, not of requests, and does not see reads. Lost writes are counted by the load test, which looks up every acknowledged write on the database that owns it.

== Code structure and usage <sec-code>

The code is a Cargo workspace. `atom-core` holds the shared types, the protocol and the checksum tree. `atom-client` is the library the application uses, with local routing, leases and locks. `atom-router` is the router as a library, where storage and data movement are plugged in through traits. `atom-api` is the example application that is measured, and `atom-lab` holds the processes of the experiments. `atom-db`, which re-exports the client and the router, and `atom-cli`, an operator tool, are reserved for later and are not part of what is measured.

The application writes to the database through a write guard, which lets the lock protocol know when in-flight writes have finished:

```rust
let write = client.write(hash).await?; // waits at a lock, looks up after waiting
sqlx::query("insert into parking_sessions (route_hash, ...) values ($1, ...)")
    .execute(&pools[write.database().0])
    .await?;
drop(write); // one write fewer in flight
```

There is no command-line tool. A move is started by sending the line `split FIRST LAST SOURCE TARGET` to the router's administration port, where `FIRST` and `LAST` are the ends of the hash range and the databases are given by number.
