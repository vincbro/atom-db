#import "../lib.typ": *
#import "../data.typ": baseline, results

= Method <ch-method>

This chapter describes what was built, what was measured and how the results are compared with PlanetScale's figures. The design of the prototype itself is described in @ch-design.

== Prototype and test data

I built the API library, the routing function, the control service and a command-line tool in Rust, with Axum and SQLx against PostgreSQL @postgresql-docs. Rust was chosen to keep the prototype's own resource use low, so that the measurements mainly show the cost of the architecture @klabnik-nichols-2023. The language compiles to machine code and has no garbage collector that could cause pauses.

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

The tests ran on equivalent virtual servers with #num(results.environment.vm_cores) processor cores and #num(results.environment.vm_memory_gb, unit: [GB]) of memory each: one for the API instances, one for the router, one or more for the databases and a separate one for k6 @k6-docs. The resources were documented and kept equal between experiments. The PostgreSQL version was #if results.environment.postgres_version == none [#missing] else [#results.environment.postgres_version].

The workload is a mix of reads and writes against the tables `customers`, `vehicles` and `parking_sessions`. The load is raised in steps. After a warm-up, every level is run #num(results.environment.runs_per_level) times, and the databases are reset to the same state before each run that is to be compared. Results are reported as the median over the runs.

== Metrics

I define *capacity* as the highest load at which at least 99 percent of requests succeed and p95 is below 250 milliseconds. p95 and p99 are the 95th and 99th percentiles of the response time. A run counts as *correct* if no acknowledged writes are lost or end up on the wrong shard.

Besides capacity and latency, I measure the processor and memory use of the control service at different numbers of API instances, the time to spread and acknowledge a new routing version, how many requests use stale routing data, and what happens to traffic when the control service cannot be reached. During a shard move I measure time, errors and the length of the write lock, as well as requests sent to the wrong shard and differences between the source and target databases.

== Comparison with PlanetScale Neki <sec-neki-method>

In September 2026 PlanetScale published a measurement of Neki, its sharded Postgres @planetscale-neki-2026. The figures serve as a reference in @ch-comparison. They are stored unchanged in `data/baseline.yaml` with a reference to the source, and I have not verified them by running Neki myself.

Atom and Neki are measured on hardware that differs by orders of magnitude. A shard in PlanetScale's test is an `r8g.16xlarge`, while Atom's test servers have #num(results.environment.vm_cores) cores. The workloads also differ: Neki ran only single-row reads by primary key, #num(baseline.peak.cache_hit_share, digits: 1) percent of which were served from cache, whereas Atom's tests mix reads and writes. Absolute requests per second are therefore not comparable. Instead I compare four quantities that do not depend on the hardware:

+ *Scaling efficiency:* the share of ideal, linear capacity that is preserved as the number of shards grows. With $Q_n$ as capacity at $n$ shards and $n_0$ as the starting point, the efficiency is $E = Q_n / ((n / n_0) dot Q_(n_0))$.
+ *Size of the routing layer:* how many routers are needed per shard to handle requests.
+ *Latency of the routing step:* how long the routing step itself takes, measured in isolation.
+ *Failure behaviour:* what happens to requests when the routing component cannot be reached.

Neki has published values for the first three, with the limitations described in @sec-caveats. The fourth is not published, so it is compared at the architecture level only.

The comparison with Citus @citus-docs is also made at the architecture level and not in performance tests. It shows which problems the prototype solves, which questions remain and when an established solution is the better fit.
