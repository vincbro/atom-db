#import "../lib.typ": *
#import "../data.typ": results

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

+ *Capacity and latency.* On one database the three solutions were within one load step of each other. As API instances and databases were added, push passed one load step more than pull at every size, #num(results.growth.last().push) against #num(results.growth.last().pull) requests per second with four pairs. At #num(results.latency.load_rps) requests per second the p99 latency was #num(results.latency.push.p99, digits: 1) ms for push and #num(results.latency.pull.p99, digits: 1) ms for pull.
+ *Resource use of the router.* With 16 instances the pull router used #num(results.router_resources.last().pull_cpu, digits: 1) percent of a core and the push router #num(results.router_resources.last().push_cpu, digits: 1) percent. No limit was reached.
+ *Propagation.* A new version was acknowledged by 64 instances within #num(results.propagation.last().max, digits: 2) ms over loopback.
+ *Disconnected instances.* No writes were lost or reached the old database. Strict TTL gave no stale reads, soft TTL did.
+ *Router unavailable.* With a 5 s lease and a 60 s outage, pull served #num(results.outage.pull.success, digits: 1) percent of requests, strict push #num(results.outage.push-strict.success, digits: 1) percent and soft push #num(results.outage.push-soft.success, digits: 1) percent.
+ *Activation during a move.* The new version can be activated once all instances have confirmed the lock and the source and target compare equal. #num(results.move.lost_writes) of #num(results.move.acknowledged_writes) acknowledged writes were lost over #num(results.move.runs) moves.

To the main question: a control service can deliver routing data outside the request path by pushing versioned tables over persistent connections, and by using leases and range locks to bound what an instance may do with an old table. Compared with pull, this gave lower tail latency, less router CPU, somewhat higher capacity as the system grew and continued service during short router outages. The price is a more complex protocol. Compared with a single database, one database showed no measurable difference in capacity, and sharding is what allows more databases to be added.

== Trade-offs

*Strict or soft TTL.* Strict TTL is the easiest to reason about but makes the router an availability dependency after one lease period. Soft TTL keeps reads available, at the price of reads that may be stale if a move happened while the instance was cut off. Writes stop under both once the lease has run out (@sec-leases).

*Length of the write lock.* The comparisons happen under the write lock and read the whole range from both databases, so the lock grows with the size of the range. Moving smaller ranges shortens it. So would checksums computed in the databases or maintained continuously, which are not built.

*Simplicity against responsibility.* Local routing takes the router out of the data plane, but in return Atom takes over responsibility for consistency, locking and moves, which a system such as Citus handles for its users @citus-docs. Atom has no replication, consensus or automatic rebalancing. Where an established solution exists and fits, it is a better choice than building one's own.

The capacity measurements on one database did not separate the three solutions, since all of them were limited by that database. Routing cost became visible in capacity only when the API instances were made the limit and databases were added with them.

For a deployed service I would choose strict TTL as the default. Soft TTL kept far more requests successful during an outage, but it answered every read after a move from the old database in the disconnect experiment. It fits only where an out-of-date answer is acceptable.

== How push scales <sec-expected-scaling>

With one database, the capacities of the three solutions were within one load step of each other (@sec-capacity). This is expected, since they are then limited by the same database, and that comparison therefore does not show what sharding gains. With one to four API instance and database pairs, capacity grew about 3.6 times for both push and pull, with push one load step higher at every size (@sec-efficiency). What follows beyond that is reasoning from the design, not a measured result.

Push scales horizontally. The database limit in the measurements belongs to a single database. With many small customers, the data and load can be spread over as many shards as needed, in principle down to one customer per shard. When the API instances become the limit, more of those can be added too. The router takes no part in ordinary requests, so neither step adds work to a shared component in the request path. In the pull model every request still passes the router, however many shards and instances there are.

Growth is not unlimited. Each API instance keeps a connection pool per shard, so the number of database connections grows with instances times shards. The router's work grows with the number of instances and changes. A single heavily loaded customer cannot be divided over several shards. In a deployed system the network between the API and the database is also slower than on one computer, so requests wait longer for the database, which affects p95. Nothing beyond four pairs has been measured.

== Sources of error and limitations

The conclusions apply to this prototype and this test environment only. The test environment is one computer running containers, so the components and the load generator compete for the same machine and the network between them is much faster than in a real deployment, the workload is constructed, and every level was run only a limited number of times.

The growth runs used API instances limited to half a core, shorter runs than the other capacity measurements and load steps of about 10 percent. They show relative growth, not the capacity of a deployed system. A planned test that limits the router, to find where it becomes the limit for pull, was not run. In the outage runs the push model recovered either in under 1 second or in almost 9 seconds, under both lease policies, so the difference between the recovery times in @tab-outage does not come from the policy. The cause was not investigated.

The order of the single-database capacities changed between two measurement sessions, and the p95 of runs near the limit varied widely, so a difference of one load step is within the noise there. The load generator ran on the same computer as the system it measured. The theoretical network estimate in @sec-network-model has not been checked against a real network.

== Further work

- Automatic rebalancing, with the instances reporting their load.
- Replication of both data and the control service, so that the control service is not a single point of failure for changes.
- Locks for pull instances, which today take no part in them.
- Convergence rounds before the lock, and checksums computed in the databases, for shorter write locks.
- Own runs of established sharding systems, such as Citus, on the same hardware as Atom.
