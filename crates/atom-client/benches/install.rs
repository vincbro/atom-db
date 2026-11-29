use std::{
    collections::HashMap,
    hint::black_box,
    sync::atomic::{AtomicBool, Ordering},
    thread,
};

use atom_client::Routing;
use atom_core::{Database, DatabaseId, Range, Route, RouteHash, Schema, Version};
use criterion::{Criterion, criterion_group, criterion_main};

const QUERIES: usize = 1024;

fn schema(version: u64) -> Schema {
    let databases = (0..4)
        .map(|index| {
            Some(Database {
                name: format!("db{index}").into(),
                url: "postgres://".into(),
            })
        })
        .collect();
    let step = u64::MAX / 10;
    let routes = (0..10_u64)
        .map(|index| Route {
            range: Range {
                first: RouteHash(index * step),
                last: RouteHash(if index == 9 {
                    u64::MAX
                } else {
                    (index + 1) * step - 1
                }),
            },
            database: DatabaseId(usize::try_from(index % 4).expect("below four")),
        })
        .collect();
    Schema::new(Version(version), 8, routes, HashMap::new(), databases).expect("valid schema")
}

fn hashes() -> Vec<RouteHash> {
    (0..QUERIES)
        .map(|index| RouteHash::of_bytes(index.to_string().as_bytes()))
        .collect()
}

fn lookup_all(routing: &Routing, queries: &[RouteHash]) {
    for &hash in queries {
        black_box(routing.lookup(black_box(hash)));
    }
}

fn read_until(routing: &Routing, queries: &[RouteHash], done: &AtomicBool) {
    while !done.load(Ordering::Relaxed) {
        lookup_all(routing, queries);
    }
}

fn install_until(routing: &Routing, done: &AtomicBool) {
    let mut version = 1;
    while !done.load(Ordering::Relaxed) {
        drop(routing.install(schema(version)));
        version += 1;
    }
}

/// Lookups on this thread while `readers` other threads look up too and, if
/// `install` is set, one thread installs new versions as fast as it can.
fn lookup(criterion: &mut Criterion, name: &str, readers: usize, install: bool) {
    let routing = Routing::new(schema(0));
    let queries = hashes();
    let done = AtomicBool::new(false);
    thread::scope(|scope| {
        for _ in 0..readers {
            scope.spawn(|| read_until(&routing, &queries, &done));
        }
        if install {
            scope.spawn(|| install_until(&routing, &done));
        }
        criterion.bench_function(name, |bencher| {
            bencher.iter(|| lookup_all(&routing, &queries));
        });
        done.store(true, Ordering::Relaxed);
    });
}

fn benches(criterion: &mut Criterion) {
    lookup(criterion, "lookup x1024, alone", 0, false);
    lookup(criterion, "lookup x1024, 3 other readers", 3, false);
    lookup(
        criterion,
        "lookup x1024, 3 other readers and an installer",
        3,
        true,
    );

    let routing = Routing::new(schema(0));
    let mut version = 1;
    criterion.bench_function("install", |bencher| {
        bencher.iter_batched(
            || {
                version += 1;
                schema(version)
            },
            |next| routing.install(next),
            criterion::BatchSize::SmallInput,
        );
    });
}

criterion_group!(group, benches);
criterion_main!(group);
