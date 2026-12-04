#import "../lib.typ": *
#import "../data.typ": results

= Method <ch-method>

This chapter describes what was built, what was measured and how push, pull and a single database are compared. The design of the prototype itself is described in @ch-design.

== Prototype and test data

I built the client library, the routing function, the control service and an example API in Rust, with Axum and SQLx against PostgreSQL @postgresql-docs. Rust was chosen to keep the prototype's own resource use low, so that the measurements mainly show the cost of the architecture @klabnik-nichols-2023. The language compiles to machine code and has no garbage collector that could cause pauses.

Every data record belongs to a customer, and the customer id is the shard key. The hash space is divided into ranges, each held by one physical database, which means that part of the data can be moved without changing the shard key. The test data contains many customers with different amounts of data and traffic, where a few customers account for a large share of the load. All tests use the same tables, indexes, queries and connection pools.

== The three solutions

I compare three solutions. They share the routing table and the installation code, so differences in the results can be attributed to how routing data is distributed (@tab-solutions).

#figure(
  tbl(
    columns: (auto, 1fr),
    align: (left, left),
    header: ([Solution], [Description]),
    rows: (
      ([*Reference*], [One PostgreSQL database without sharding.]),
      ([*Pull*], [Sharding with local routing. The instance checks the routing version with the control service before every request.]),
      ([*Push*], [Sharding with local routing. The control service holds persistent TCP connections and pushes changes. This is the main solution.]),
    ),
  ),
  caption: [The three solutions compared.],
  kind: table,
) <tab-solutions>

== Test environment and load

The tests ran on one computer, with every database, API instance and router in its own Docker container, limited to #num(results.environment.vm_cores) processor cores each. A database container had #num(results.environment.vm_memory_gb, unit: [GB]) of memory and an API or router container #num(results.environment.app_memory_gb, unit: [GB]). The load generator k6 @k6-docs ran on the same computer, outside the containers. The limits were kept equal between experiments. The PostgreSQL version was #if results.environment.postgres_version == none [#missing] else [#results.environment.postgres_version].

The workload is a mix of reads and writes against the tables `customers`, `vehicles` and `parking_sessions`. The load is raised in steps. After a warm-up, every level is run #num(results.environment.runs_per_level) times, and the databases are reset to the same state before each run that is to be compared. Results are reported as the median over the runs.

== Growth runs <sec-growth-method>

A second set of runs compares push and pull as the system grows. Each API instance was limited to 0.5 processor cores, so that it and not the database was the limit, and the databases kept their 2 cores. One, two and four API instances were each matched by one database, with the hash space split evenly. Every instance had 32 connections to each database, and the load generator spread its users evenly over the instances. The load was raised from 2,800 requests per second per pair in steps of 400. Push and pull took turns at each level, with 3 runs per level, 15 seconds of warm-up and 30 seconds measured.

== Metrics

I define *capacity* as the highest load at which at least 99 percent of requests succeed and p95 is below 250 milliseconds. p95 and p99 are the 95th and 99th percentiles of the response time. A run counts as *correct* if no acknowledged writes are lost or end up on the wrong shard.

Besides capacity and latency, I measure the processor and memory use of the control service at different numbers of API instances, the time to spread and acknowledge a new routing version, and what happens to traffic when the control service cannot be reached. During a shard move I measure time, errors, the length of the write lock and the writes held at it. I also count acknowledged writes that are missing from the database that owns them, and rows written to the source after the final comparison.

== How the solutions are compared <sec-comparison-method>

Push is compared with pull and with a single database on the same hardware, with the same load and test data, so absolute numbers can be set side by side (@ch-comparison). Five quantities are compared: capacity, latency, the router's resource use, the cost of the routing step and the behaviour when the router cannot be reached.

Neki @planetscale-neki-2026 and Citus @citus-docs are mentioned at the architecture level only, as examples of systems with a component in the request path. They are not measured.
