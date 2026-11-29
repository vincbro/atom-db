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
      ([`Schema(version, ttl)`], [The router sends a routing table and a new lease.]),
      ([`Renew`], [The instance requests renewal of the lease (heartbeat).]),
      ([`Ack(version)`], [The instance confirms that a version is installed.]),
      ([`Lock(range)`], [The router asks the instance to hold writes to the range.]),
      ([`LockConfirm`], [The instance has no in-flight writes to the range.]),
      ([`Unlock(schema)`], [The router releases the lock and sends a new table.]),
    ),
  ),
  caption: [Messages between the router and an API instance.],
  kind: table,
) <tab-protocol>

#todo[Check the list against the protocol in `atom-core` once it is written.]

== Appendix C: Test configuration

Server resources, PostgreSQL version, k6 scripts and connection pool settings are given here once the tests have been run.

#todo[Fill in from `environment` in `data/results.yaml` and from `infra/`.]
