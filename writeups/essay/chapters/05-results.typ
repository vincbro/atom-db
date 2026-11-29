#import "../lib.typ": *
#import "../data.typ": results

= Results <ch-results>

This chapter reports the measurements of Atom, one sub-question at a time. Every value is read from `data/results.yaml`, so the chapter rebuilds without text changes when new measurements are entered. A value that has not yet been measured appears as a dashed box.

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

The push model's capacity was a factor #num(ratio(results.capacity.push, results.capacity.single), digits: 1) of the single database's and a factor #num(ratio(results.capacity.push, results.capacity.pull), digits: 1) of the pull model's. The pull model pays for one extra round trip to the router on every request, so the router's capacity bounds what the instances can do together, while in the push model the databases set the limit.

#todo[Confirm against the data what limited each solution: the database, the router or the API instance. This answers sub-question 1.]

== Latency <sec-latency>

At a fixed load of #num(results.latency.load_rps, unit: [requests/s]) the response times were as in @tab-latency.

#figure(
  tbl(
    columns: (1fr, auto, auto, auto),
    align: (left, right, right, right),
    header: ([Solution], [p50 (ms)], [p95 (ms)], [p99 (ms)]),
    rows: (
      ([Single database], num(results.latency.single.p50), num(results.latency.single.p95), num(results.latency.single.p99)),
      ([Pull], num(results.latency.pull.p50), num(results.latency.pull.p95), num(results.latency.pull.p99)),
      ([Push], num(results.latency.push.p50), num(results.latency.push.p95), num(results.latency.push.p99)),
    ),
  ),
  caption: [Response time at a fixed load of #num(results.latency.load_rps) requests per second.],
  kind: table,
) <tab-latency>

The pull model adds one check against the router to every request, so its latency exceeds the push model's by roughly the cost of that check (@tab-routing-step). The push model performs only a local lookup and should therefore stay close to the single database.

== Resource use of the control service <sec-resources>

@tab-resources shows the router's processor and memory use at different numbers of API instances, with the load at 70 percent of capacity.

#figure(
  tbl(
    columns: (1fr, auto, auto, auto, auto),
    align: (left, right, right, right, right),
    header: ([Instances], [Push CPU (%)], [Pull CPU (%)], [Push memory (MB)], [Pull memory (MB)]),
    rows: results.router_resources.map(r => (
      [#r.instances],
      num(r.push_cpu),
      num(r.pull_cpu),
      num(r.push_mem),
      num(r.pull_mem),
    )),
  ),
  caption: [Resource use of the router at 70 percent of capacity, per number of API instances.],
  kind: table,
) <tab-resources>

In the push model the router handles only renewals and changes, so its load follows the number of connections. In the pull model it sits in the path of every request, so its load follows the request rate.

#todo[Describe how the curves grow and at what number of instances the router becomes a limit. This answers sub-question 2.]

== Propagation of a new routing version <sec-propagation>

@tab-propagation shows the time until all instances have installed and acknowledged a new version in the push model. In the pull model the version spreads at the next request, so it has no propagation time of its own and pays per request instead.

#figure(
  tbl(
    columns: (1fr, auto, auto, auto),
    align: (left, right, right, right),
    header: ([Instances], [p50 (ms)], [p95 (ms)], [Max (ms)]),
    rows: results.propagation.map(r => ([#r.instances], num(r.p50), num(r.p95), num(r.max))),
  ),
  caption: [Time until all instances have installed and acknowledged a new routing version (push).],
  kind: table,
) <tab-propagation>

#todo[Describe how the time grows with the number of instances and what causes the tail (max). This answers sub-question 3.]

== Disconnected instances and lease length <sec-lease-results>

A disconnected instance keeps using its table until the lease expires (@sec-leases). The lease length is a trade-off between the load on the router and how long a move may have to wait. @tab-ttl shows it, with #num(results.clients) clients.

#figure(
  tbl(
    columns: (auto, auto, auto, auto),
    align: (right, right, right, right),
    header: ([Lease (s)], [Renewals/s], [Longest wait before a move (s)], [Successful requests during outage, strict (%)]),
    rows: results.ttl.map(r => (
      [#r.seconds],
      num(ratio(results.clients, r.seconds), digits: 1),
      num(r.wait_s, digits: 1),
      num(r.outage_success),
    )),
  ),
  caption: [Lease length against renewal rate, waiting time and availability during an outage of #results.outage_seconds seconds. The renewal rate is for #num(results.clients) clients.],
  kind: table,
) <tab-ttl>

A shorter lease means more renewals per second for the router but a shorter wait before a move can start. A longer lease reverses the trade-off.

#todo[Report the runs in which an instance was disconnected during a routing change: was any stale routing data used after the lease expired, and did any write end up on the wrong shard? This answers sub-question 4.]

== When the control service cannot be reached <sec-outage>

During an outage of #results.outage_seconds seconds the solutions differ for a structural reason. The pull model checks the version on every request and therefore cannot serve any request while the router is down. The push model with strict TTL keeps serving until the leases run out and then loses availability (@tab-ttl). The push model with soft TTL keeps serving every range that is not about to be moved, and no routing changes or moves are started during the outage.

#todo[Add the measured share of successful requests during the outage for pull, push with strict TTL and push with soft TTL, and how quickly the system recovers when the router returns. This is probably the most important practical difference between the models, so give it a figure. It answers sub-question 5.]

== Shard move <sec-move-results>

Moving a range of #num(results.move.rows) rows (@sec-move) took #num(results.move.total_s, unit: [s]) from start to prune. @tab-move shows the time per step. The write lock holds from step 3 to step 5.

#figure(
  tbl(
    columns: (auto, 1fr, auto),
    align: (center, left, right),
    header: ([Step], [Event], [Time]),
    rows: (
      ([1], [Baseline: first copy of #num(results.move.rows) rows], num(results.move.step_copy_s, unit: [s])),
      (
        [2],
        [Convergence, three rounds (#results.move.rounds_rows.map(n => num(n)).join(", ") rows)],
        num(results.move.step_converge_s, unit: [s]),
      ),
      ([3], [Lock and confirmation from all instances], num(results.move.step_lock_ms, unit: [ms])),
      ([4], [Final comparison and re-copy], num(results.move.step_final_ms, unit: [ms])),
      ([5], [Unlock with the new table], num(results.move.step_unlock_ms, unit: [ms])),
      ([6], [Prune the range in A], num(results.move.step_prune_s, unit: [s])),
    ),
  ),
  caption: [Time per step of a shard move of #num(results.move.rows) rows.],
  kind: table,
) <tab-move>

The write lock had a median of #num(results.move.lock_ms_p50, unit: [ms]) and a maximum of #num(results.move.lock_ms_max, unit: [ms]). At most #num(results.move.held_writes_max) writes were waiting during the lock. Across #num(results.move.runs) runs in which the move took place while a new version was spreading, #num(results.move.lost_writes) writes were lost and #num(results.move.wrong_shard_writes) ended up on the wrong shard.

#todo[Explain what determines the length of the lock (how much has changed since the previous comparison) and confirm that every waiting write landed on the new owner after the unlock. This answers sub-question 6.]
