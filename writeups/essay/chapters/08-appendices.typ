#import "../lib.typ": *

= Appendices

== Appendix A: Source code and raw data

The source code is in the repository `vincbro/atom-db`. Raw data, test scripts, program versions and configurations are kept under `results/` so that the experiments can be repeated.

#todo[Fill in version numbers and commit ids when the work is finished.]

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
    ),
  ),
  caption: [Messages between the router and an API instance.],
  kind: table,
) <tab-protocol>

The messages match `atom_core::wire::Message`: length-prefixed frames, a one-byte tag and big-endian fixed-width fields, with no serialization library.

== Appendix C: Test configuration

Server resources, PostgreSQL version, k6 scripts and connection pool settings are given here once the tests have been run.

#todo[Fill in from `environment` in `data/results.yaml` and from `infra/`.]
