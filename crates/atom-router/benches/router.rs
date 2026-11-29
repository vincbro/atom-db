//! The router's per-client work: what it costs to answer one ack and to hand one
//! client the current schema. Both run once per client per version, so they
//! decide how the router's cost grows with the number of instances.

use std::{collections::HashMap, env, fs, hint::black_box, path::PathBuf, process};

use atom_core::{Database, DatabaseId, Range, Route, RouteHash, Schema, Version};
use atom_router::{ClientId, Config, Router, SqliteStore};
use criterion::{Criterion, criterion_group, criterion_main};

const CLIENTS: u64 = 64;
const DATABASES: usize = 16;
const ROUTES: u64 = 64;
const OVERRIDES: u64 = 1024;

const CONFIG: Config = Config {
    ttl_ms: 5_000,
    margin_ms: 500,
};

/// A schema the size of a real deployment's: 16 databases, 64 routes, 1024 overrides.
fn schema() -> Schema {
    let step = u64::MAX / ROUTES;
    let routes: Box<[Route]> = (0..ROUTES)
        .map(|index| Route {
            range: Range {
                first: RouteHash(index * step),
                last: RouteHash(if index == ROUTES - 1 {
                    u64::MAX
                } else {
                    (index + 1) * step - 1
                }),
            },
            database: DatabaseId(usize::try_from(index).expect("64 fits") % DATABASES),
        })
        .collect();
    let overrides: HashMap<_, _> = (0..OVERRIDES)
        .map(|hash| (RouteHash(hash * 7 + 1), DatabaseId(0)))
        .collect();
    let databases: Box<[Option<Database>]> = (0..DATABASES)
        .map(|index| {
            Some(Database {
                name: format!("db{index}").into(),
                url: format!("postgres://db{index}").into(),
            })
        })
        .collect();
    Schema::new(Version(1), 10, routes, overrides, databases).expect("a valid schema")
}

struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        for suffix in ["", "-wal", "-shm"] {
            let mut path = self.0.clone().into_os_string();
            path.push(suffix);
            drop(fs::remove_file(path));
        }
    }
}

fn router_benchmarks(criterion: &mut Criterion) {
    let file = TempFile(env::temp_dir().join(format!("atom-router-bench-{}.db", process::id())));
    let store = SqliteStore::open(&file.0).expect("a temporary file opens");
    let mut router = Router::init(store, schema(), CONFIG, 0).expect("an empty store starts");
    for client in 0..CLIENTS {
        router
            .hello(ClientId(client), Version(1), 0)
            .expect("a client at the current version says hello");
    }

    let mut next = 0_u64;
    criterion.bench_function("router/ack_sqlite", |bencher| {
        bencher.iter(|| {
            next += 1;
            let client = ClientId(next % CLIENTS);
            router.ack(client, Version(1), next).expect("an ack");
        });
    });
    // what one push costs the router for one client: the frame it sends
    criterion.bench_function("router/frame_for_one_client", |bencher| {
        bencher.iter(|| {
            next += 1;
            let client = ClientId(next % CLIENTS);
            black_box(router.schema_for(client, next).expect("a known client"));
        });
    });
}

criterion_group!(benches, router_benchmarks);
criterion_main!(benches);
