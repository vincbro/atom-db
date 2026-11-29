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

The first lookup takes constant time and the second logarithmic time in the number of ranges, which is about ten in the experiments. Each request needs one hash computation, one table lookup and one binary search. The whole table, with its version number, both layers and the directory of databases, is an immutable structure that is replaced with a single atomic pointer swap. Every request therefore sees a consistent version, and an installation can never show a new override together with an old range table. Locks are not part of this structure, since a lock changes without a new version and is undone by a timeout. Each instance keeps them next to the table, so installing a new table never has to rebuild them.

A customer is not bound to its range. The range only says where the customer lives by default. A single customer that loads its database too hard can be moved out with an override.

== Leases, heartbeats and locks <sec-leases>

Every routing table the router sends to an instance carries a lease, a time to live (TTL) that is separate for each client. Every new table renews the client's lease. When the time approaches zero, the instance requests a renewal over the TCP connection, which acts as the router's heartbeat: the router sees which connections are alive and which have drifted away. The lease also gives a safe bound for disconnected instances. After the last renewal plus the lease time and a margin, the router can count on the instance no longer using its old table @gray-cheriton-1989.

Locks are range-based, so only the affected part of the hash space is locked and everything else continues. The router sends a lock, each instance stops accepting new writes to the range, lets in-flight writes finish and replies with a confirmation. When the work is done, the router sends an unlock, which always contains a new routing table. Reads are never blocked. A write that waited for the lock looks up its route after it wakes, so that it lands on the new owner. The lock has a lease of its own: if no unlock arrives within the time limit, the instance unlocks with the old table and the move is aborted.

The lease can be interpreted in two ways when the router cannot be reached. With *strict TTL*, the instance stops serving requests when the lease has expired. With *soft TTL*, it keeps serving every range that is not about to be moved. Soft TTL gives better availability, but requires that the router never starts a move of a range until all instances have acknowledged the new version or their leases have run out. Both variants are measured in @sec-outage.

== Shard moves with checksum trees <sec-move>

A shard move should not have to stop writes during the copy. One alternative would be to let every client record its writes and send them to the router at the lock. That works poorly: the clients' logs have no common order, so an older write can be applied on top of a newer one, and if a client dies its log is lost. Atom therefore compares the source and target databases with a checksum tree @merkle-1987, and the clients do not need to know that a move is in progress.

The move of a range, for example the upper half of the hash space from database A to a newly registered database B, proceeds as follows:

+ *Baseline:* the router builds a checksum tree over the range in A and copies the range to B. Writes continue to A in the meantime.
+ *Convergence:* the trees in A and B are compared. Where a branch differs it is split into smaller parts until the differing rows are found, and only those rows are copied again. Each round is smaller than the last.
+ *Lock:* the router locks the range. When all instances have confirmed, A has no in-flight writes to the range.
+ *Final comparison:* a last comparison is made and any differences are copied. If anything still differs, the move is aborted.
+ *Unlock:* the router sends an unlock with the new table, in which the range points to B. The instances acknowledge the new version.
+ *Prune:* only when all instances have acknowledged, or their leases have expired, is the range deleted from A.

The trees divide the rows into buckets by hash value and not by position, so an insert or delete affects only one bucket. A row that exists on only one side produces a differing bucket, so no tombstones are needed for deletes. The write lock holds from step 3 to step 5, and its length is determined by how much has changed since the previous comparison.

The safety invariant is that no acknowledged write may be lost or end up on the wrong shard. It is checked with the range's checksums in the source and the target, and by counting requests routed to a shard that does not own the key.

== Code structure and usage <sec-code>

The code is a Cargo workspace with five crates. `atom-core` holds the shared types, the protocol and the checksum tree. `atom-client` is the library the application uses, with local routing, leases and locks. `atom-router` is the router as a library, where storage and data movement are plugged in through traits. `atom-cli` is the command-line tool, and `atom-db` is the library users add, which bundles the client and the router, version-locked so that they can never drift apart.

The application writes to the database through a write guard, which lets the lock protocol know when in-flight writes have finished:

```rust
let write = atom.write(&customer_id).await?; // waits at a lock, looks up after waiting
sqlx::query("insert into parking_sessions (route_hash, ...) values ($1, ...)")
    .bind(write.route_hash())
    .execute(write.pool())
    .await?;
drop(write); // in-flight writes decrease by one
```

The operator works with the `atdb` command:

```sh
atdb register db --url postgres://... --name orders-2 --host ROUTER:PORT
atdb split 0x8000000000000000 --name orders-2 --host ROUTER:PORT
atdb status --host ROUTER:PORT
```

#todo[The command-line tool is only planned in the README. Check that the examples match the finished code, and replace the code example with what was actually built.]
