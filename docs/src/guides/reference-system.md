# The reference system

`atom-api` is the parking API every experiment runs against. It is not published and it is not part of Atom: it is the application that Atom routes for. It exists so that single, pull and push are compared on exactly the same requests and the same data.

## What it is

An Axum and SQLx service over three tables: `customers`, `vehicles` and `parking_sessions`. Every table has a `route_hash` column with an index on it, holding the [route hash](../concepts/route-hash.md) of the customer, and every request names exactly one customer, so it touches one database.

| Request | What it does |
| --- | --- |
| `GET /health` | `ok`. |
| `GET /customers/{customer}/vehicles` | The customer's vehicles. |
| `GET /customers/{customer}/sessions` | The customer's 50 newest parking sessions. |
| `POST /customers/{customer}/sessions` | Starts a session. The body is `{"vehicle_id": 1}`; the answer is the new session's `id`. |
| `POST /customers/{customer}/sessions/{session}/end` | Ends a session. |

How a request finds its database is behind one trait, `Pools`: the routing is the only thing that differs between the systems, so everything else is shared. There are two implementations:

- `Single` sends everything to one pool. It is the baseline.
- `Routed` asks an `atom-client` which database the customer's hash lives on, and uses the pool of that database. It is the push system or the pull system, depending on the client's mode.

## Test data

`atom-api seed` writes deterministic test data: the same options always give the same rows, so every compared run starts from the same state. The data is skewed on purpose, in three tiers:

| Tier | Customers | Share of all sessions |
| --- | --- | --- |
| Hot | the first 10 | 20 percent together |
| Warm | the next 1 percent | 30 percent together |
| The rest | everyone else | 50 percent together |

A customer's id decides its tier and its hash decides where it lives, so every tier is spread over the whole hash space. The load test sends traffic with the same shape, so the hot customers are hot in requests too.

The defaults give 100 000 customers, about 250 000 vehicles and 3 million sessions, 385 MB, in about 8 seconds.

## Running it

You need Docker. The database and the API have fixed resources (2 CPUs and 2 GB for the database, 2 CPUs and 1 GB for the API) so a result means the same thing on every run.

```sh
# the database (PostgreSQL 17.6, published on 127.0.0.1:55432)
docker compose -f infra/docker-compose.yml up -d db

# drop, create and fill the tables
cargo run --profile dist -p atom-api -- seed \
    --database-url postgres://atom:atom@localhost:55432/atom

# the API (published on 127.0.0.1:3000)
docker compose -f infra/docker-compose.yml up -d --build api

curl http://127.0.0.1:3000/customers/1/vehicles
```

To run the push or the pull system instead, see [Running push and pull](push-and-pull.md).

`seed` takes `--seed`, `--customers` and `--sessions-per-customer`. `serve` takes `--database-url`, `--listen` and `--connections`, the size of the connection pool (32 by default).

The host port is 55432 because 5432 is often taken.

## Testing against PostgreSQL

`just test-db` starts the database, wipes and seeds it, and runs the tests that need it.
