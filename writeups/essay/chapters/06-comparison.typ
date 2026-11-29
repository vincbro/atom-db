#import "../lib.typ": *
#import "../data.typ": baseline, results

= Comparison with PlanetScale Neki <ch-comparison>

Neki is PlanetScale's sharded Postgres, and it is a good reference for what a router in the request path costs. This chapter sets Atom's figures against the numbers PlanetScale has published @planetscale-neki-2026, using the four quantities chosen in @sec-neki-method. The Neki figures are taken from the source and stored unchanged in `data/baseline.yaml`.

== The architectures side by side

Both systems divide Postgres at the customer level, but they place the routing in different locations (@fig-compare-architecture). In Neki every request passes through a layer of routers that looks up the right shard. In Atom the lookup happens in the API instance, and the router is used only for changes.

#figure(
  {
    set text(size: 9.5pt)
    let row(label, a, b, c) = (
      align(right + horizon, text(font: head-font, size: 9pt, weight: "bold", fill: accent-dark, label)),
      a,
      arrow,
      b,
      arrow,
      c,
    )
    grid(
      columns: (22mm, 0.8fr, auto, 1.3fr, auto, 1.1fr),
      column-gutter: 6pt,
      row-gutter: 12pt,
      align: center + horizon,
      ..row([Neki], node[Client / app], node(fill: reference-colour.lighten(60%))[Router layer \ #text(size: 8.5pt)[in every request's path]], node[Shard 1 #sym.dots Shard N]),
      ..row([Atom], node[Client], node(stroke: 1.2pt + accent)[API instance \ #text(size: 8.5pt)[local table]], node[Shard 1 #sym.dots Shard N]),
    )
  },
  caption: [Neki places a router layer in every request's path (grey). Atom looks up locally in the API instance, and the router stays outside the data plane.],
) <fig-compare-architecture>

== Scaling efficiency <sec-efficiency>

Scaling efficiency shows how much of linear capacity is preserved when shards are added (see the definition in @sec-neki-method). PlanetScale measured at 5, 50 and 512 shards (@tab-neki), and Atom is measured at 1, 2 and 4 shards.

#let neki-runs = baseline.runs
#let neki-base = neki-runs.first()
#let neki-eff(run) = efficiency(run.shards, run.qps, neki-base.shards, neki-base.qps)

#figure(
  tbl(
    columns: (auto, auto, auto, auto, auto),
    align: (right, right, right, right, right),
    header: ([Shards], [Routers], [Requests/s], [Requests/s per shard], [Routers per shard]),
    rows: neki-runs.map(r => (
      [#r.shards],
      [#r.routers],
      num(r.qps),
      num(r.qps / r.shards),
      num(r.routers / r.shards, digits: 2),
    )),
  ),
  caption: [PlanetScale's published runs of Neki @planetscale-neki-2026. The per-shard columns are computed from the published values.],
  kind: table,
) <tab-neki>

@fig-efficiency compares the efficiency. Neki stayed close to 100 percent between 5 and 50 shards (#num(neki-eff(neki-runs.at(1)), digits: 1) percent), and at 512 shards it was above 100 percent. The latter is not a sign of superlinear scaling. The load generator had headroom and drove each shard above the 200,000 requests per second target (@sec-caveats).

#figure(
  {
    let atom-base = results.scaling.first()
    let atom-rows = results.scaling.slice(1).map(s => (
      label: [Atom, #atom-base.shards #sym.arrow.r #s.shards shards],
      value: efficiency(s.shards, s.qps, atom-base.shards, atom-base.qps),
      own: true,
    ))
    let neki-rows = neki-runs.slice(1).map(r => (
      label: [Neki, #neki-base.shards #sym.arrow.r #r.shards shards],
      value: neki-eff(r),
      own: false,
    ))
    legend((([Neki (published)], reference-colour), ([Atom (own measurement)], accent)))
    v(6pt)
    bars((..neki-rows, ..atom-rows), unit: [%], digits: 1, scale: 120)
  },
  caption: [Scaling efficiency: measured capacity as a share of linear scaling from the starting point. 100 percent means every added shard contributes as much as the first.],
) <fig-efficiency>

The two starting points differ, 5 shards for Neki and 1 for Atom, so effects that appear only at the first step, such as the overhead of a single shard, are not comparable. The comparison concerns the shape of the curve and not its level.

== Cost of the routing layer <sec-routing-layer>

Neki ran #num(neki-runs.at(1).routers) routers for #num(neki-runs.at(1).shards) shards, and #num(neki-runs.last().routers) for #num(neki-runs.last().shards) (@tab-neki), roughly one router per shard once the system has scaled up. The routers run on their own `8xlarge` instances, and each shard on an `r8g.16xlarge`. The routing layer is therefore a substantial part of the operating cost, and it has to be scaled out in step with the databases.

In Atom the lookup lives in the API instances, which already exist. The data plane has zero routers, and the control service is a single instance regardless of the number of shards (@tab-routing-layer). This is a property of the design and not a measured value. The price is that consistency, locking and moves are handled by Atom's own code (@ch-design), and that the control service is a single point of failure for changes but not for ordinary requests.

#figure(
  tbl(
    columns: (1fr, auto, auto),
    align: (left, right, right),
    header: ([], [Neki], [Atom]),
    rows: (
      ([Routers in the data plane at #neki-runs.last().shards shards], num(neki-runs.last().routers), [0]),
      ([Routers per shard at #neki-runs.last().shards shards], num(neki-runs.last().routers / neki-runs.last().shards, digits: 2), [0]),
      ([Control service instances], [not published], [1]),
      ([Router in every request's path], [yes], [no]),
    ),
  ),
  caption: [Size of the routing layer. Atom's values follow from the design and are not measured.],
  kind: table,
) <tab-routing-layer>

== Latency of the routing step <sec-routing-step-comparison>

PlanetScale reports latency at the router: p99 was #num(baseline.peak.p99_router_ms, digits: 2, unit: [ms]) at the router and #num(baseline.peak.p99_client_ms, digits: 2, unit: [ms]) at the client during the sustained 512-shard run. The median at the router is given only in a figure caption, at about #num(baseline.peak.p50_router_us, unit: [µs]). The routing step in Neki thus costs on the order of a millisecond at the median: a network hop and a process.

In Atom the routing step is a local lookup in memory. @tab-routing-step sets the published values against Atom's.

#figure(
  tbl(
    columns: (1fr, auto),
    align: (left, right),
    header: ([Measure], [Value]),
    rows: (
      ([Neki, router, p50 (figure caption)], num(baseline.peak.p50_router_us, unit: [µs])),
      ([Neki, router, p99], num(baseline.peak.p99_router_ms, digits: 2, unit: [ms])),
      ([Neki, client, p99], num(baseline.peak.p99_client_ms, digits: 2, unit: [ms])),
      ([Atom, local lookup, median], num(results.routing.local_lookup_ns, unit: [ns])),
      ([Atom, pull check against the router, median], num(results.routing.pull_check_ms, digits: 2, unit: [ms])),
    ),
  ),
  caption: [The cost of the routing step itself. The Neki values are PlanetScale's. The Atom values are measured separately as a microbenchmark.],
  kind: table,
) <tab-routing-step>

The pull check is the closest counterpart to a router hop in Atom, so it is the right point of comparison with Neki's roughly one millisecond. The local lookup shows what the data plane gains.

== What the comparison does not show <sec-caveats>

PlanetScale describes the limitations in its own text, and they apply to this comparison as well:

- *Reads only.* The Neki run was simple single-row reads by primary key, with no writes, joins or cross-shard queries. Atom's hardest cases, locks and moves, involve writes and are not in their measurement.
- *Cache.* About #num(baseline.peak.cache_hit_share, digits: 1) percent of reads were served from cache, so 200,000 requests per second per shard is a ceiling for the cheapest kind of query.
- *No replication and no failover.* Each shard was a primary without replicas, and no failover took place during the measured period.
- *Self-reported.* PlanetScale measured its own system, and the figures have not been independently reproduced. The source is also not fully consistent: the text gives 512 shards and 480 routers, while the dashboard caption says 513 and 483, and p99 at the router appears as 6.06 and 6.13 ms.
- *Different hardware.* The difference in size makes absolute numbers incomparable, which is why the comparison is made on efficiency and ratios.

#callout[Conclusion of the comparison][
  Neki shows that a router in the request path can scale almost linearly if the routing layer is scaled out in step with the databases, at the price of roughly one router per shard and one extra hop per request. The question for Atom is whether local routing gives the same scaling without that layer, and what is paid instead in consistency and move logic.
]
