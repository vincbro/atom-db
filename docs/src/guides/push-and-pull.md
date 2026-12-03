# Running push and pull

The push and the pull system are the same API, database and router. They differ in how the API learns of a new routing schema: see [the client](../reference/client.md).

## The router process

`atom-router` (in the `atom-lab` crate) is the router as a process: its state is a SQLite file and its clients connect over TCP.

```sh
atom-router --listen 0.0.0.0:7000 --store router.db \
    --database a=postgres://atom:atom@db:5432/atom
```

The first start builds version 1 from the `--database` flags, giving each database an equal part of the hash space in order (one database holds everything). Every later start reads the store and ignores the flags. `--ttl-ms` and `--margin-ms` set the lease the router puts on every schema (5000 and 500 by default). `--spare NAME=URL` adds a database that owns nothing yet, and `--admin ADDR` accepts the command that [moves a range](../reference/shard-move.md#on-postgresql) to it.

## The API

`atom-api serve` takes the system with `--routing`:

```sh
atom-api serve --routing push --router router:7000 --lease strict   # or soft
atom-api serve --routing pull --router router:7000 --pull-connections 16
atom-api serve --database-url postgres://...            # single, as before
```

A routed API takes its databases from the routing schema it fetches, so it needs no `--database-url`. It opens `--connections` connections to each database in that schema when it starts. `--pull-connections` is the size of the pull client's pool of connections to the router (16 by default), and it is part of what a pull measurement means.

## With Docker

`infra/docker-compose.yml` has the services behind two profiles. Run one system at a time, since they share host port 3000:

```sh
docker compose -f infra/docker-compose.yml --profile push up -d --build db router api-push
docker compose -f infra/docker-compose.yml --profile pull up -d --build db router api-pull
```

The router has fixed resources like the other services (2 CPUs and 1 GB), so its CPU and memory use in a run, which `just load` samples, are comparable between runs. `just load push ...` and `just load pull ...` start the right services themselves.

## Measuring how fast a change spreads

`atom-propagation` starts a router and N push clients in one process, over real TCP on the loopback interface, installs a new schema many times and prints how long each took, from the moment the router handed the schema to its connections to the moment the last client's ack was handled:

```sh
atom-propagation --instances 64 --runs 300
```

```text
instances,run,propagation_us
64,1,507
64,2,491
...
```

The clients are light (no application behind them), so a large number of them measures the router and the transport and not an application. The essay states that limit, and that loopback has no network latency.
