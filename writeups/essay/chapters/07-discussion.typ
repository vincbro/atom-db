#import "../lib.typ": *

= Discussion and conclusions <ch-discussion>

== Answers to the questions

#figure(
  tbl(
    columns: (auto, 1fr, auto),
    align: (center, left, left),
    header: ([No.], [Sub-question], [Answered in]),
    rows: (
      ([1], [Capacity and latency of push, pull and a single database], [@sec-capacity, @sec-latency]),
      ([2], [Number of API instances and resource use of the control service], [@sec-resources]),
      ([3], [How quickly a new routing version reaches all instances], [@sec-propagation]),
      ([4], [Disconnected instances and stale routing data], [@sec-lease-results]),
      ([5], [Availability when the control service cannot be reached], [@sec-outage]),
      ([6], [Activating a new version during a shard move without lost writes], [@sec-move-results]),
    ),
  ),
  caption: [Where each sub-question is answered.],
  kind: table,
) <tab-questions>

#todo[Write a short, direct answer per question with one measured value each, then an overall answer to the main question. The answers should state what the measurements show, not what the design hoped for.]

== Trade-offs

*Strict or soft TTL.* Strict TTL is the easiest to reason about but makes the router an availability dependency after one lease period. Soft TTL keeps reads available, at the price of reads that may be stale if a move happened while the instance was cut off. Writes stop under both once the lease has run out (@sec-leases).

*Length of the write lock.* The comparisons happen under the write lock and read the whole range from both databases, so the lock grows with the size of the range. Moving smaller ranges shortens it. So would checksums computed in the databases or maintained continuously, which are not built.

*Simplicity against responsibility.* Local routing takes the router out of the data plane, but in return Atom takes over responsibility for consistency, locking and moves, which a system such as Citus handles for its users @citus-docs. Atom has no replication, consensus or automatic rebalancing. Where an established solution exists and fits, it is a better choice than building one's own.

#todo[Add what surprised you, what was easier or harder than expected, and which variant (strict or soft TTL) you would choose for a deployed service. Support every claim with a result.]

== How push is expected to scale <sec-expected-scaling>

With one database, the capacities of the three solutions were within one load step of each other (@sec-capacity). This is expected, since they are then limited by the same database, and the comparison therefore does not show what sharding gains. The following is reasoning from the design and @tab-cpu, not a measured result.

Push scales horizontally. The database limit in the measurements belongs to a single database. With many small customers, the data and load can be spread over as many shards as needed, in principle down to one customer per shard. When the API instances become the limit, more of those can be added too. The router takes no part in ordinary requests, so neither step adds work to a shared component in the request path. In the pull model every request still passes the router, however many shards and instances there are.

Growth is not unlimited. Each API instance keeps a connection pool per shard, so the number of database connections grows with instances times shards. The router's work grows with the number of instances and changes. A single heavily loaded customer cannot be divided over several shards. In a deployed system the network between the API and the database is also slower than on one computer, so requests wait longer for the database, which affects p95. None of this expectation has been measured (@sec-efficiency).

== Sources of error and limitations

The conclusions apply to this prototype and this test environment only. The test environment is one computer running containers, so the components and the load generator compete for the same machine and the network between them is much faster than in a real deployment, the workload is constructed, and every level was run only a limited number of times.

#todo[Add sources of error that appeared during the measurements, such as noise between runs, warm-up effects or limitations in k6.]

== Further work

- Automatic rebalancing, with the instances reporting their load.
- Replication of both data and the control service, so that the control service is not a single point of failure for changes.
- Locks for pull instances, which today take no part in them.
- Convergence rounds before the lock, and checksums computed in the databases, for shorter write locks.
- Own runs of established sharding systems, such as Citus, on the same hardware as Atom.
