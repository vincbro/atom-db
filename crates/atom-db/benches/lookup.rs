//! What it costs a request to learn where its customer lives, in each model: a push
//! client reads its local schema, and a pull client first asks the router whether its
//! version is current. The router runs in this process on the loopback interface, so the
//! pull figure is the cost of the protocol and the router's handling, and a real network
//! adds its own latency on top.

use std::{collections::HashMap, hint::black_box, num::NonZeroUsize, sync::Arc};

use atom_client::{Client, Mode, Policy};
use atom_core::{Database, DatabaseId, Range, Route, RouteHash, Schema, Version};
use atom_router::{Config, MemoryStore, Router, Server};
use criterion::{Criterion, criterion_group, criterion_main};
use tokio::{net::TcpListener, runtime::Runtime};

const CONFIG: Config = Config {
    ttl_ms: 5_000,
    margin_ms: 500,
};

fn schema() -> Schema {
    Schema::new(
        Version(1),
        4,
        Box::from([Route {
            range: Range {
                first: RouteHash(0),
                last: RouteHash(u64::MAX),
            },
            database: DatabaseId(0),
        }]),
        HashMap::new(),
        Box::from([Some(Database {
            name: "a".into(),
            url: "postgres://a".into(),
        })]),
    )
    .expect("one route over everything is valid")
}

fn lookup_benchmarks(criterion: &mut Criterion) {
    let runtime = Runtime::new().expect("a runtime starts");
    let (push, pull) = runtime.block_on(async {
        let router =
            Router::init(MemoryStore::new(), schema(), CONFIG, 0).expect("an empty store starts");
        let server = Arc::new(Server::new(router));
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a free port");
        let address = listener.local_addr().expect("a bound address").to_string();
        tokio::spawn(async move { server.serve(listener).await });
        let push = Client::connect(
            &address,
            Mode::Push {
                policy: Policy::Strict,
            },
        )
        .await
        .expect("the router is up");
        let one = NonZeroUsize::MIN;
        let pull = Client::connect(&address, Mode::Pull { connections: one })
            .await
            .expect("the router is up");
        (push, pull)
    });

    let hash = RouteHash(0x1234_5678_9abc_def0);
    criterion.bench_function("lookup/push_local", |bencher| {
        bencher.iter(|| runtime.block_on(async { black_box(push.lookup(hash).await) }));
    });
    criterion.bench_function("write/push_no_lock", |bencher| {
        bencher.iter(|| {
            runtime
                .block_on(async { black_box(push.write(hash).await.map(|write| write.database())) })
        });
    });
    criterion.bench_function("lookup/pull_version_check", |bencher| {
        bencher.iter(|| runtime.block_on(async { black_box(pull.lookup(hash).await) }));
    });
}

criterion_group!(benches, lookup_benchmarks);
criterion_main!(benches);
