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

== Growth with API instances and databases <sec-efficiency>

On one database all three solutions are limited by that database. To measure what routing costs when the system grows, each API instance was limited to half a core, so that the API was the limit, and was given a database of its own. Push and pull were run with one, two and four such pairs (@sec-growth-method). @tab-growth shows the capacities.

#let first = results.growth.first()

#figure(
  tbl(
    columns: (1fr, auto, auto, auto, auto),
    align: (right, right, right, right, right),
    header: ([Pairs], [Push (requests/s)], [Pull (requests/s)], [Push speed-up], [Pull speed-up]),
    rows: results.growth.map(r => (
      [#r.pairs],
      num(r.push),
      num(r.pull),
      num(ratio(r.push, first.push), digits: 2),
      num(ratio(r.pull, first.pull), digits: 2),
    )),
  ),
  caption: [Capacity per number of API instance and database pairs.],
  kind: table,
) <tab-growth>

Both models grew with the number of pairs, to about 3.6 times the capacity with four. Push passed one load step more than pull at every size, between 11 and 13 percent higher. The gap did not widen as pairs were added. The steps are coarse, so the size of the gap is uncertain by about one step. With four pairs, pull failed the next step narrowly, with a p95 of 265 ms against the limit of 250 ms.

#figure(
  tbl(
    columns: (auto, auto, auto, auto, auto, auto),
    align: (right, right, right, right, right, right),
    header: ([Pairs], [Load (requests/s)], [Push API CPU (%)], [Pull API CPU (%)], [Push router CPU (%)], [Pull router CPU (%)]),
    rows: results.growth.map(r => (
      [#r.pairs],
      num(r.cpu_rps),
      num(r.push_api_cpu),
      num(r.pull_api_cpu),
      num(r.push_router_cpu),
      num(r.pull_router_cpu),
    )),
  ),
  caption: [Processor use in percent of one core. API use is summed over the instances at the given load; router use is at the pull model's capacity.],
  kind: table,
) <tab-growth-cpu>

At the same load below capacity the pull model's API instances used more processor time than the push model's, which fits with the extra call they make for every request. The difference was smaller with four pairs than with one. The pull model's router used more as pairs and load were added, while the push model's stayed near zero. The router did not become the limit in these runs, so the point where it would was not measured.

== A theoretical network <sec-network-model>

In the test environment all components ran on one computer, so a message between them took almost no time. This section estimates what a network would add. It is a calculation, not a measurement. Assume a round trip of 5 ms between an API instance and a database, and of 5 ms between an API instance and the router. Every request in the example API makes one database query. The pull model also asks the router once before the query, while the push model asks nothing. The time between the router and the databases does not enter a request, since the router takes no part in the query. It affects shard moves, where the router copies and compares the rows.

The estimated response time is the measured median at #num(results.latency.load_rps) requests per second plus the round trips (@tab-network-latency).

#figure(
  tbl(
    columns: (1fr, auto, auto, auto),
    align: (left, right, right, right),
    header: ([Round trip to router and database], [Push p50 (ms)], [Pull p50 (ms)], [Pull / push]),
    rows: (0.5, 1, 5).map(d => {
      let push = results.latency.push.p50 + d
      let pull = results.latency.pull.p50 + 2 * d
      ([#d ms], num(push, digits: 1), num(pull, digits: 1), num(ratio(pull, push), digits: 1))
    }),
  ),
  caption: [Estimated median response time with network delay (theoretical).],
  kind: table,
) <tab-network-latency>

With 5 ms, a pull request would take almost twice as long as a push request. The longer the round trip is compared with the work itself, the closer the ratio comes to two.

The delay also limits how many requests one instance can have under way. A connection that carries one request at a time can serve at most one per round trip, so $c$ connections give at most $c \/ d$ requests per second at a round trip of $d$ seconds. The prototype gives each instance 32 connections to each database and 16 to the router for pull checks. At 5 ms this is at most 6,400 queries per second to each database, but at most 3,200 checks per second for a whole pull instance. A push instance can raise its limit by spreading its data over more databases. A pull instance stays at 3,200 until it is given more router connections or the checks are sent without waiting for each other. This limit follows from how the prototype is built, not from the pull model as such. The extra round trip in the response time does follow from the model.

The estimate leaves out variation in network delay, queueing and the processor time of handling more requests at once.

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
