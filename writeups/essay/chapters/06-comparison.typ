#import "../lib.typ": *
#import "../data.typ": results

= Push, pull and a single database <ch-comparison>

This chapter sets the push model, the main subject of this thesis, beside the pull model and a single database. All three run the same API on the same hardware, so the differences come from how a request finds its database.

== The architectures side by side

In the single database there is nothing to route. In the pull model the lookup is local, but every request first asks the router whether the routing version is current. In the push model the router sends changes when they happen and takes no part in ordinary requests (@fig-compare-architecture).

#figure(
  {
    set text(size: 9.5pt)
    let row(label, a, b) = (
      align(right + horizon, text(font: head-font, size: 9pt, weight: "bold", fill: accent-dark, label)),
      node[Client],
      arrow,
      a,
      arrow,
      b,
    )
    grid(
      columns: (16mm, auto, auto, 1.4fr, auto, 0.8fr),
      column-gutter: 6pt,
      row-gutter: 12pt,
      align: center + horizon,
      ..row([Single], node[API instance], node[One database]),
      ..row([Pull], node(fill: reference-colour.lighten(60%))[API instance \ #text(size: 8.5pt)[asks the router on every request]], node[Shard 1 #sym.dots N]),
      ..row([Push], node(stroke: 1.2pt + accent)[API instance \ #text(size: 8.5pt)[local table, router sends changes]], node[Shard 1 #sym.dots N]),
    )
  },
  caption: [Where a request goes in the three solutions. Only pull has the router in the path of every request.],
) <fig-compare-architecture>

== The measurements side by side

@tab-compare gathers the figures from @ch-results.

#let most = results.router_resources.last()

#figure(
  tbl(
    columns: (1fr, auto, auto, auto),
    align: (left, right, right, right),
    header: ([Measure], [Single], [Pull], [Push]),
    rows: (
      ([Capacity (requests/s)], num(results.capacity.single), num(results.capacity.pull), num(results.capacity.push)),
      ([p95 latency at #num(results.latency.load_rps) requests/s (ms)], num(results.latency.single.p95, digits: 1), num(results.latency.pull.p95, digits: 1), num(results.latency.push.p95, digits: 1)),
      ([p99 latency at the same load (ms)], num(results.latency.single.p99, digits: 1), num(results.latency.pull.p99, digits: 1), num(results.latency.push.p99, digits: 1)),
      ([Router CPU at #most.instances instances (% of a core)], none, num(most.pull_cpu, digits: 1), num(most.push_cpu, digits: 1)),
    ),
  ),
  caption: [The three solutions on the same hardware and load. A dash means the solution has no router.],
  kind: table,
) <tab-compare>

== Cost of the routing step <sec-routing-step-comparison>

A single database has no routing step. @tab-routing-step compares the two ways of routing, each measured separately as a microbenchmark.

#figure(
  tbl(
    columns: (1fr, auto),
    align: (left, right),
    header: ([Routing step], [Median]),
    rows: (
      ([Push: local lookup], num(results.routing.local_lookup_ns, digits: 1, unit: [ns])),
      ([Pull: version check against the router], num(results.routing.pull_check_ms, digits: 3, unit: [ms])),
    ),
  ),
  caption: [The cost of the routing step itself.],
  kind: table,
) <tab-routing-step>

== Scaling of the push model <sec-efficiency>

@fig-efficiency shows how much of linear capacity the push model keeps when databases are added (see @sec-comparison-method).

#figure(
  {
    let base = results.scaling.first()
    bars(
      results.scaling.slice(1).map(s => (
        label: [#base.shards #sym.arrow.r #s.shards shards],
        value: efficiency(s.shards, s.qps, base.shards, base.qps),
        own: true,
      )),
      unit: [%],
      digits: 1,
      scale: 120,
    )
  },
  caption: [Scaling efficiency of push: measured capacity as a share of linear scaling from one database.],
) <fig-efficiency>

== What each solution gives and costs

#figure(
  tbl(
    columns: (auto, 1fr, 1fr),
    align: (left, left, left),
    header: ([Solution], [Gives], [Costs]),
    rows: (
      ([*Single*], [Nothing to route or keep consistent.], [One server limits both data and traffic.]),
      ([*Pull*], [A change is seen at the next request.], [One round trip per request, and no requests while the router is down.]),
      ([*Push*], [No router in the request path.], [Leases, locks and acknowledgements to keep instances consistent.]),
    ),
  ),
  caption: [What follows from each design.],
  kind: table,
) <tab-trade-offs>
