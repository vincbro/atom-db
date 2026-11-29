use std::{collections::HashMap, hint::black_box};

use atom_core::{Database, DatabaseId, Range, Route, RouteHash, Schema, Version};
use criterion::{Criterion, criterion_group, criterion_main};

const QUERIES: usize = 1024;

fn hashes(seed: u32) -> Vec<RouteHash> {
    (0..QUERIES)
        .map(|index| RouteHash::of_bytes(format!("{seed}-{index}").as_bytes()))
        .collect()
}

/// `count` equal routes over the whole hash space, over four databases in turn.
fn schema(count: u64, overrides: &[RouteHash]) -> Schema {
    let databases = (0..4)
        .map(|index| {
            Some(Database {
                name: format!("db{index}").into(),
                url: "postgres://".into(),
            })
        })
        .collect();
    let step = u64::MAX / count;
    let routes = (0..count)
        .map(|index| Route {
            range: Range {
                first: RouteHash(index * step),
                last: RouteHash(if index + 1 == count {
                    u64::MAX
                } else {
                    (index + 1) * step - 1
                }),
            },
            database: DatabaseId(usize::try_from(index % 4).expect("below four")),
        })
        .collect();
    let overrides = overrides
        .iter()
        .map(|&hash| (hash, DatabaseId(3)))
        .collect::<HashMap<_, _>>();
    Schema::new(Version(1), 10, routes, overrides, databases)
        .expect("the benchmark schema is valid")
}

fn lookup(criterion: &mut Criterion) {
    let queries = hashes(0);
    let overridden = hashes(1);
    let with_overrides = schema(10, &overridden);

    // the flat array the design started with, as the number to beat: 512 entries, one shift
    let flat: Box<[DatabaseId]> = (0..512).map(|index| DatabaseId(index % 4)).collect();

    let mut group = criterion.benchmark_group("lookup");
    let mut index = 0;
    group.bench_function("flat_512_baseline", |bencher| {
        bencher.iter(|| {
            index = (index + 1) % QUERIES;
            flat[(black_box(queries[index]).0 >> 55) as usize]
        });
    });
    for count in [4, 10, 64] {
        let schema = schema(count, &[]);
        group.bench_function(format!("routes_{count}"), |bencher| {
            bencher.iter(|| {
                index = (index + 1) % QUERIES;
                schema.lookup(black_box(queries[index]))
            });
        });
    }
    for (name, queries) in [
        ("routes_10_override_miss", &queries),
        ("routes_10_override_hit", &overridden),
    ] {
        group.bench_function(name, |bencher| {
            bencher.iter(|| {
                index = (index + 1) % QUERIES;
                with_overrides.lookup(black_box(queries[index]))
            });
        });
    }
    group.finish();
}

criterion_group!(benches, lookup);
criterion_main!(benches);
