#import "../lib.typ": *

= Introduction <ch-introduction>

This thesis is about how to split a PostgreSQL database without turning the router into a bottleneck, and what that costs in latency, capacity and complexity.

== Background

A single database is simple to use, but it can only handle a limited amount of data and traffic. When that limit approaches, the data can be divided across several databases, which is known as sharding. Every request then has to reach the right database. The usual solutions put a proxy or a coordinator in front of the databases @kleppmann-2017. The central component then becomes part of every request: it adds latency and can become both a bottleneck and a single point of failure.

PlanetScale's Neki is a current example. Neki divides Postgres across many shards and keeps a layer of routers in the request path. PlanetScale has published how it scales from 5 to 512 shards @planetscale-neki-2026. That makes it a useful reference, because it shows what a router in the request path costs when it is built and operated by a large team.

I worked on the question during my internship at ParkingAid AB. After consulting my supervisor I decided to explore a different division of labour: routing happens locally in every API instance, and the central service is used only when the routing changes.

== Purpose and research questions

The purpose is to show what extra cost sharding brings, how quickly and safely routing changes spread, and how the system behaves during outages and shard moves. The result gives ParkingAid AB, and others who consider sharding, a basis for judging performance, availability and risk.

#callout[Main question][
  How can a control service deliver routing data to the local routing tables of API instances without ordinary requests having to pass through the control service? What measurable differences are there between the push model, the pull model and a single database?
]

The main question is divided into six sub-questions, answered one by one in @ch-results:

+ How do the push and pull models affect the capacity and latency of the system?
+ How does the number of API instances affect the resource use of the control service?
+ How quickly does a new routing version reach all connected API instances?
+ How does the system handle disconnected API instances and stale routing data?
+ What happens to availability when the control service cannot be reached?
+ When can the system activate a new routing version during a shard move without writes being lost or ending up on the wrong shard?

A seventh question puts the results in perspective: how does the scaling and routing cost of Atom's local routing compare with the figures PlanetScale has published for Neki?

== Delimitations

The work covers local routing, push and pull of routing data, ranges of the hash space (the virtual shards of the plan), error handling, shard moves and measurement. It does not cover distributed consensus, automatic rebalancing, full multi-region operation, replication, disaster recovery or service discovery for production. A customer always lives on a single shard, so queries, joins and transactions across shards are not examined.

The comparison with Neki is based on PlanetScale's own published measurements. I have not run Neki myself, and the hardware differs by orders of magnitude, so the comparison concerns the shape of the scaling and the cost of routing, not absolute numbers (@sec-neki-method). The control service is a single instance, so it is a single point of failure for changes but not for ordinary requests.

== Outline

The method, and how the comparison with PlanetScale is made, is described in @ch-method, and the design of Atom in @ch-design. The results are reported in @ch-results and set against Neki in @ch-comparison. @ch-discussion answers the questions, discusses trade-offs and sources of error, and points out further work.
