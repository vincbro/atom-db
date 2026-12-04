#import "../lib.typ": *

= Appendices

== Appendix A: Source code and raw data

The source code is in the repository `vincbro/atom-db`. Raw data, test scripts, program versions and configurations are kept under `results/` so that the experiments can be repeated.

Capacity, latency, router resources, propagation, disconnected instances, outages and shard moves were measured at commit `004e7a3`, and the growth runs at commit `8eda009`, with the script `results/quick/grow/quick_grow.py`.

== Appendix B: Control-plane messages

#figure(
  tbl(
    columns: (auto, 1fr),
    align: (left, left),
    header: ([Message], [Meaning]),
    rows: (
      ([`Hello(version)`], [The instance connects and states its current routing version.]),
      ([`Schema(ttl, schema)`], [The router sends a routing table and a new lease.]),
      ([`Renew`], [The instance requests renewal of the lease (heartbeat).]),
      ([`Ack(version)`], [The instance confirms that a version is installed.]),
      ([`Lock(id, cells, reason, timeout)`], [The router asks the instance to hold writes to the cells for at most the timeout.]),
      ([`LockConfirm(id)`], [The instance holds the lock and has no in-flight writes to its cells.]),
      ([`Unlock(id, ttl, schema)`], [The router releases the lock and sends a new table.]),
      ([`Check(version)`], [A pull instance asks whether its version is current, without being registered for pushes.]),
      ([`Current`], [The router answers a check from an instance that is up to date.]),
      ([`Released(id, held)`], [The instance has let go of the lock and reports how many writes waited for it.]),
    ),
  ),
  caption: [Messages between the router and an API instance.],
  kind: table,
) <tab-protocol>

The messages match `atom_core::wire::Message`: length-prefixed frames, a one-byte tag and big-endian fixed-width fields, with no serialization library.

== Appendix C: Test configuration

#figure(
  tbl(
    columns: (auto, 1fr),
    align: (left, left),
    header: ([Part], [Configuration]),
    rows: (
      ([Computer], [Apple M1 Pro, 10 cores, 32 GB, macOS 27.2]),
      ([Docker], [29.10.1, with 10 cores and 7.7 GB for all containers together]),
      ([Database], [PostgreSQL 17.6, 2 cores, 2 GB, `shared_buffers=512MB`, `max_connections=200`, `fsync=on`]),
      ([API instance], [2 cores, 1 GB, 32 database connections shared between the instances]),
      ([Router], [2 cores, 1 GB, lease of 5 seconds]),
      ([Pull instance], [16 connections to the router]),
      ([Load generator], [k6 2.4.0, `bench/workload.js`, 15 percent writes, 30 s warm-up and 60 s measured]),
      ([Test data], [100,000 customers, about 3 million parking sessions, fixed seed]),
    ),
  ),
  caption: [Test configuration. The files are `infra/docker-compose.yml` and `bench/`. The growth runs differ as described in @sec-growth-method.],
  kind: table,
) <tab-configuration>
