#import "../lib.typ": *
#import "../data.typ": results

= Results <ch-results>

This chapter reports the measurements of Atom, one sub-question at a time. The values in the tables are the medians recorded in `data/results.yaml`.

== Capacity <sec-capacity>

@fig-capacity shows the highest load at which at least 99 percent of requests succeeded and p95 stayed below 250 ms.

#figure(
  bars(
    (
      (label: [Single database], value: results.capacity.single, own: true),
      (label: [Pull, local routing], value: results.capacity.pull, own: true),
      (label: [Push, local routing], value: results.capacity.push, own: true),
    ),
    unit: [requests/s],
  ),
  caption: [Capacity of the three solutions: highest load with at least 99 percent successful requests and p95 below 250 ms. Median over #num(results.environment.runs_per_level) runs.],
) <fig-capacity>

The three capacities lie within one load step of 1 000 requests per second of each other. The order between them did not repeat when the same measurement was made in an earlier session, so these runs do not show that any of the three has a higher capacity than another on one database.

@tab-cpu shows the processor use at each solution's capacity, where #num(results.environment.vm_cores * 100) percent means that a container uses all its cores.

#figure(
  tbl(
    columns: (1fr, auto, auto, auto),
    align: (left, right, right, right),
    header: ([Solution], [API (%)], [Database (%)], [Router (%)]),
    rows: (("single", [Single database]), ("pull", [Pull]), ("push", [Push])).map(((key, label)) => {
      let c = results.cpu_at_capacity.at(key)
      (label, num(c.api), num(c.db), if c.router == none { none } else { num(c.router) })
    }),
  ),
  caption: [Mean processor use at capacity, in percent of one core. A dash means the solution has no router.],
  kind: table,
) <tab-cpu>

All three solutions ran on one database here. In all three, that one database was closer to its limit than the API instance. This suggests that p95 grows mainly because requests wait for the database, although waiting time was not measured directly. This is the limit that sharding is meant to remove by adding databases (@sec-expected-scaling), not a limit of a sharded system as a whole. The pull model's router had processor time to spare, so these runs do not show it limiting the capacity.

== Latency <sec-latency>

At a fixed load of #num(results.latency.load_rps, unit: [requests/s]) the response times were as in @tab-latency.

#figure(
  tbl(
    columns: (1fr, auto, auto, auto),
    align: (left, right, right, right),
    header: ([Solution], [p50 (ms)], [p95 (ms)], [p99 (ms)]),
    rows: (
      ([Single database], num(results.latency.single.p50, digits: 1), num(results.latency.single.p95, digits: 1), num(results.latency.single.p99, digits: 1)),
      ([Pull], num(results.latency.pull.p50, digits: 1), num(results.latency.pull.p95, digits: 1), num(results.latency.pull.p99, digits: 1)),
      ([Push], num(results.latency.push.p50, digits: 1), num(results.latency.push.p95, digits: 1), num(results.latency.push.p99, digits: 1)),
    ),
  ),
  caption: [Response time at a fixed load of #num(results.latency.load_rps) requests per second.],
  kind: table,
) <tab-latency>

The pull model adds one check against the router to every request, and its latency was higher, most clearly in the tail. How much one check costs on its own is shown in @tab-routing-step. The push model performs only a local lookup, and its p50 and p95 matched the single database.

== Resource use of the control service <sec-resources>

@tab-resources shows the router's processor and memory use at different numbers of API instances, with the load at 70 percent of capacity.

#figure(
  tbl(
    columns: (1fr, auto, auto, auto, auto),
    align: (left, right, right, right, right),
    header: ([Instances], [Push CPU (%)], [Pull CPU (%)], [Push memory (MB)], [Pull memory (MB)]),
    rows: results.router_resources.map(r => (
      [#r.instances],
      num(r.push_cpu, digits: 1),
      num(r.pull_cpu, digits: 1),
      num(r.push_mem, digits: 1),
      num(r.pull_mem, digits: 1),
    )),
  ),
  caption: [Resource use of the router at 70 percent of capacity, per number of API instances.],
  kind: table,
) <tab-resources>

In the push model the router handles only renewals and changes, so its load follows the number of connections. In the pull model it sits in the path of every request, so its load follows the request rate.

From 2 to 16 instances the pull model's router CPU rose from #num(results.router_resources.first().pull_cpu, digits: 1) to #num(results.router_resources.last().pull_cpu, digits: 1) percent of a core at the same request rate, while the push model's stayed near zero. Memory stayed below 7 MB in both. The router did not become a limit at up to 16 instances, so the number at which it would was not measured. How the router's load grows with the request rate and the number of pairs is shown in @tab-growth-cpu.

== Propagation of a new routing version <sec-propagation>

@tab-propagation shows the time until all instances have installed and acknowledged a new version in the push model. In the pull model the version spreads at the next request, so it has no propagation time of its own and pays per request instead.

#figure(
  tbl(
    columns: (1fr, auto, auto, auto),
    align: (left, right, right, right),
    header: ([Instances], [p50 (ms)], [p95 (ms)], [Max (ms)]),
    rows: results.propagation.map(r => ([#r.instances], num(r.p50, digits: 2), num(r.p95, digits: 2), num(r.max, digits: 2))),
  ),
  caption: [Time until all instances have installed and acknowledged a new routing version (push).],
  kind: table,
) <tab-propagation>

The median time was #num(results.propagation.first().p50, digits: 2) ms with 4 instances and #num(results.propagation.last().p50, digits: 2) ms with 64, and no measured propagation took more than 1 ms. The time grew little from 4 to 16 instances and more at 64. The measurement ran the router and light clients in one process, with an in-memory store and TCP over the loopback interface. It shows the cost of the protocol itself, without network delay or an application behind the clients. The cause of the slowest cases was not examined.

== Disconnected instances and lease length <sec-lease-results>

A disconnected instance can write with its table until the lease expires, and the router waits that long for it (@sec-leases). The lease length is a trade-off between the load on the router and how long a move may have to wait. @tab-ttl shows it, with #num(results.clients) clients.

#figure(
  tbl(
    columns: (auto, auto, auto, auto),
    align: (right, right, right, right),
    header: ([Lease (s)], [Renewals/s], [Longest wait of a move (s)], [Successful requests during outage, strict (%)]),
    rows: results.ttl.map(r => (
      [#r.seconds],
      num(ratio(if results.clients == none { none } else { 3 * results.clients }, r.seconds), digits: 1),
      num(r.wait_s, digits: 1),
      num(r.outage_success, digits: 1),
    )),
  ),
  caption: [Lease length against renewal rate, waiting time and availability during an outage of #results.outage_seconds seconds. The renewal rate is for #num(results.clients) clients, each renewing three times per lease.],
  kind: table,
) <tab-ttl>

A shorter lease means more renewals per second for the router but a shorter wait before a move can start. A longer lease reverses the trade-off.

In a separate experiment one push instance was cut off from the router just before a move and went on reading and writing the range that moved. It ran in one process with the rows in memory, so it tests the protocol and not PostgreSQL. @tab-disconnect sums the runs over all three lease lengths.

#figure(
  tbl(
    columns: (1fr, auto, auto),
    align: (left, right, right),
    header: ([Over all runs], [Strict], [Soft]),
    rows: (
      ("runs", "reads_after_switch", "stale_reads", "stale_writes", "lost_writes", "refused_writes")
        .zip(([Runs], [Reads answered after the switch], [of them from the old database], [Writes to the old database after the switch], [Writes lost], [Writes refused]))
        .map(((key, label)) => (label, num(results.disconnect.strict.at(key)), num(results.disconnect.soft.at(key))))
    ),
  ),
  caption: [What an instance that was cut off did while a range moved.],
  kind: table,
) <tab-disconnect>

Neither policy wrote to the old database after the switch, and no write was lost. Writes that could not be made safely were refused. The difference is in reads. With strict TTL the cut-off instance answered no reads after the switch, so it never used stale routing data after its lease had expired. With soft TTL it went on answering reads, and all #num(results.disconnect.soft.stale_reads) of those answered after the switch came from the old database. Soft TTL therefore trades correct reads for availability, while writes are protected under both.

== When the control service cannot be reached <sec-outage>

During an outage of #results.outage_seconds seconds the solutions differ for a structural reason. The pull model checks the version on every request and therefore cannot serve any request while the router is down. The push model with strict TTL keeps serving until the leases run out and then loses availability (@tab-ttl). The push model with soft TTL keeps answering reads, but refuses writes once the lease has run out.

@tab-outage shows the measured share of successful requests while the router was down, with a lease of 5 seconds, and the time to recover.

#figure(
  tbl(
    columns: (1fr, auto, auto),
    align: (left, right, right),
    header: ([Solution], [Successful during outage (%)], [Recovery (s)]),
    rows: (("pull", [Pull]), ("push-strict", [Push, strict TTL]), ("push-soft", [Push, soft TTL])).map(((key, label)) => (
      label,
      num(results.outage.at(key).success, digits: 1),
      num(results.outage.at(key).recovery_s, digits: 1),
    )),
  ),
  caption: [Availability while the router is down for #results.outage_seconds seconds.],
  kind: table,
) <tab-outage>

The pull model served nothing while the router was down. Push with strict TTL served requests only until its lease ran out, about #num(results.outage.push-strict.success, digits: 1) percent of the outage with a 5 s lease, and longer leases gave more (@tab-ttl). Push with soft TTL kept #num(results.outage.push-soft.success, digits: 1) percent successful, which is close to the share of reads in the workload, since reads continued and writes were refused. In practice push turns a router outage from an immediate stop into a delayed one under strict TTL, and into a loss of writes only under soft TTL.

The recovery times in the table should not be compared between the two push policies. Individual push runs recovered either in under 1 second or in almost 9 seconds under both, and the table shows the median of three runs. The pull runs all recovered in under 1 second.

== Shard move <sec-move-results>

Moving a range of #num(results.move.rows) rows (@sec-move), half of the hash space, took #num(results.move.total_s, digits: 1, unit: [s]) from start to prune, as the median of #num(results.move.runs) runs under #num(results.move.rate_rps, unit: [requests/s]) with one API instance. @tab-move shows the time per step. The write lock holds from step 2 to step 4.

#figure(
  tbl(
    columns: (auto, 1fr, auto),
    align: (center, left, right),
    header: ([Step], [Event], [Time]),
    rows: (
      ([1], [First copy of #num(results.move.rows) rows, while writes go on], num(results.move.step_copy_s, digits: 1, unit: [s])),
      ([2], [Lock and confirmation from the instance], num(results.move.step_confirm_ms, digits: 2, unit: [ms])),
      ([3], [Comparison, re-copy of #num(results.move.corrected_rows) rows and a second comparison], num(results.move.step_compare_s, digits: 1, unit: [s])),
      ([4], [Unlock with the new table, until acknowledged], num(results.move.step_unlock_ms, digits: 2, unit: [ms])),
      ([5], [Prune the range in A], num(results.move.step_prune_s, digits: 1, unit: [s])),
    ),
  ),
  caption: [Median time per step of a shard move of #num(results.move.rows) rows.],
  kind: table,
) <tab-move>

The write lock had a median of #num(results.move.lock_ms_p50, unit: [ms]) and a maximum of #num(results.move.lock_ms_max, unit: [ms]). At most #num(results.move.held_writes_max) writes were waiting during the lock. Across the #num(results.move.runs) runs, #num(results.move.lost_writes) of #num(results.move.acknowledged_writes) acknowledged writes were lost and #num(results.move.wrong_shard_writes) rows were written to the source after the comparison.

The lock is dominated by the comparison, which took #num(results.move.step_compare_s, digits: 1, unit: [s]) of a median lock of #num(results.move.lock_ms_p50, unit: [ms]). The comparison reads the whole range from both databases, so by design the lock grows with the size of the range, although only one size was measured. The new version is activated at the unlock, after every instance has confirmed the lock and the two sides have compared equal. In all runs every acknowledged write was found on the database that owns it, including the writes that had waited at the lock, and no row was written to the source after the comparison.
