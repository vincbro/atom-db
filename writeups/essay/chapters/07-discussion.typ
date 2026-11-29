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
      ([7], [Scaling and routing cost against Neki], [@ch-comparison]),
    ),
  ),
  caption: [Where each sub-question is answered.],
  kind: table,
) <tab-questions>

#todo[Write a short, direct answer per question with one measured value each, then an overall answer to the main question. The answers should state what the measurements show, not what the design hoped for.]

== Trade-offs

*Strict or soft TTL.* Strict TTL is the easiest to reason about but makes the router an availability dependency after one lease period. Soft TTL gives better availability but requires that the router never starts a move of a range until all instances have acknowledged or expired (@sec-leases).

*Length of the write lock.* The final comparison happens under the write lock, so the length of the lock follows how much has changed since the previous round and the size of the range. If the write load is high, more rounds are needed before the lock, or hashes that are maintained continuously instead of recomputed.

*Simplicity against responsibility.* Local routing takes the router out of the data plane, but in return Atom takes over responsibility for consistency, locking and moves, which a system such as Citus handles for its users @citus-docs. Atom has no replication, consensus or automatic rebalancing. Where an established solution exists and fits, it is a better choice than building one's own.

#todo[Add what surprised you, what was easier or harder than expected, and which variant (strict or soft TTL) you would choose for a deployed service. Support every claim with a result.]

== Sources of error and limitations

The conclusions apply to this prototype and this test environment only. The test environment is small and virtual, the network between the servers is probably faster than in a real deployment, the workload is constructed, and every level was run only a limited number of times. The comparison with Neki rests on figures published by the vendor and not on own runs (@sec-caveats).

#todo[Add sources of error that appeared during the measurements, such as noise between runs, warm-up effects or limitations in k6.]

== Further work

- Automatic rebalancing based on the data the clients already report.
- Replication of both data and the control service, so that the control service is not a single point of failure for changes.
- A finer grid for write locks, if a lock turns out to hold back too much traffic.
- Continuously maintained checksum trees for shorter write locks.
- Own runs of Neki or Citus on the same hardware as Atom, so that the comparison can be made in absolute numbers.
