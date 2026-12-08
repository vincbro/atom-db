# Load testing

The load test is how the numbers in the essay are produced. It lives in `bench/` and needs Docker and [k6](https://k6.io).

## The workload

`bench/workload.js` is an **open model**: it starts a fixed number of requests per second whatever the system does. A closed model, with a fixed number of users who each wait for a reply, slows down when the system slows down, which makes a slow system look better than it is. Here, if the system cannot keep up, arrivals fail or queue, and both count against it.

Each run has two phases at the same rate: a 30-second **warm-up** and a 60-second **measured** phase. Only the measured phase counts.

The requests are the [reference system's](reference-system.md): 15 percent start a session (a write), and the rest are split between listing vehicles and listing sessions. Customers are picked with the same skew as the data: 20 percent of requests go to the 10 hot customers, 30 percent to the warm 1 percent, and 50 percent to the rest.

## Running it

```sh
# measure the single database at stepped rates, five runs each
just load single 4000,7000,8000,9000 --runs 5

# the same load against the push and the pull system
just load push 4000,7000,8000,9000 --runs 5
just load pull 4000,7000,8000,9000 --runs 5

# print the median per rate and the capacity, and fill results.yaml
just report single --load-rps 4000
```

Before **every** run the runner re-seeds the database (the seed is deterministic) and restarts the API, and for push and pull the router too, so every run starts from the same rows with empty pools and caches. During the run it samples CPU, memory, network and connection counts for every container.

The runner refuses a tree with uncommitted changes (`--allow-dirty` overrides it), so the commit recorded in `meta.json` is the code that ran.

## What is kept

Every run writes its raw files to `results/<system>/rate-<n>/run-<m>/`:

| File | Contents |
| --- | --- |
| `k6.json` | The k6 summary, with the measured phase tagged apart from the warm-up. |
| `samples.csv` | CPU (percent of one core, so up to 200 for a 2-CPU container), memory, network and connections, about every two seconds. |
| `k6.log` | k6's output. |
| `meta.json` | The system, rate, durations, commit, whether the tree was dirty, and the k6 and PostgreSQL versions. |

Nothing is summarised while running. `just report` reads these files.

## How capacity is decided

A run **passes** a rate when at least 99 percent of the requests that should have happened succeeded (a failed request or an arrival with no free virtual user counts as a failure) and its p95 latency is under 250 ms. A rate passes when the **median over its runs** passes. The capacity of a system is the highest rate that passes **with every lower rate passing too**: the first failing rate ends the search, so a lucky median above the knee never counts.

`just report` writes the capacity, the latency at a chosen load, and the tool versions into `writeups/essay/data/results.yaml`, which is where the essay reads its numbers from.

## Everything at once

`just overnight` runs all of the above except the several-database runs (`--only scaling`), and the move runs, in one session and fills `results.yaml`. It wants a committed tree, mains power and no other project's containers, keeps the machine awake, moves earlier raw results to `results/previous/`, and logs to `results/overnight.log`. A failed step is listed at the end and does not stop the rest. `just overnight --rehearse` runs every step once and short, into `target/rehearsal/`, without touching the real results. `--only STEP...` reruns some steps.

## Several databases

`just load push RATES --shards N --results results/scaling/shards-N` splits the rows over N databases (1 to 4) by hash range, each with the same limits, and measures push on them. `atom-api seed --shard I/N` writes one database's part: the same rows and ids as a full seed, only fewer. `just report scaling` fills the capacities, and skips one whose highest rate still passed. The databases and k6 share one computer, so check the CPU samples before blaming a flat curve on anything else.

## Without a database

`just experiment propagation` runs `atom-propagation` at 4, 16 and 64 clients, 300 times each. `just experiment disconnect` runs `atom-disconnect`: one push client is cut off and half the hash space is moved, for strict and soft TTL at leases of 1, 5 and 15 s, five times each. Both keep their raw lines under `results/` and fill `results.yaml`. `just report outage` fills the outage figures after the outage runs.

## Router outage runs

`just outage <variant>` kills the router under a steady load and records how many requests still succeed. The variants are `pull`, `push-strict` and `push-soft`, and `--ttl-ms` sets the lease the router grants (default 5000). One run starts the system, runs k6 at `--rate` requests per second (default 500, well under capacity), stops the router container after `--before` seconds, starts it again `--outage` seconds later and keeps loading for `--after` seconds.

Raw points are written gzipped (and left out of git for their size) to `results/outage/<variant>-ttl<ms>/run-<n>/points.json.gz`, next to a `result.json` with the success share per second, the share during the outage and the recovery time: the seconds from the router's restart until a second again succeeds at 99 percent.

A smoke run with a 2 s lease showed a strict push client failing about a second after the router died, and serving again 0.2 s after it returned.

## Shard move runs

A move needs a second, empty database. Start it and give it the API's tables, then start the push system with the spare named, and start a move while k6 runs:

```sh
docker compose -f infra/docker-compose.yml --profile move up -d db-b
cargo run --profile dist -p atom-api -- seed --customers 0 --database-url postgres://atom:atom@localhost:55433/atom
SPARE=b=postgres://atom:atom@db-b:5432/atom docker compose -f infra/docker-compose.yml --profile push up -d --build db router api-push
just move 9223372036854775808 18446744073709551615 0 1
```

The last line moves the upper half of the hash space from database 0 to database 1 and prints the report. The router's schema must already list `db-b`, which only the first start of a new router store does. The store is inside the container, so `docker compose ... up -d --force-recreate router` gives each run a fresh one.

## A shard move under load

`just move-load` starts the push system with an empty second database, runs k6 at `--rate` requests per second, moves the upper half of the hash space while it runs, and then looks up every write the API acknowledged on the database that owns it. Each run writes `results/move/run-<m>/result.json` with the move's report, `lost_writes` and `left_on_source`, and the command fails if either or `wrong_shard_writes` is not zero.
