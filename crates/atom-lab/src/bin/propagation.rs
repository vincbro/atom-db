//! How long a new schema takes to reach every push client.
//!
//! ```sh
//! atom-propagation --instances 16 --runs 200
//! ```
//!
//! Starts a router and N push clients in this process, over real TCP on the loopback
//! interface, installs a new schema `runs` times and prints, for each, the time from the
//! moment the router handed the schema to its connections to the moment the last
//! client's ack was handled. The clients are light (no API behind them), so a
//! large N measures the router and the transport and not an application.

use std::{env, process::ExitCode, sync::Arc, time::Duration};

use atom_client::{Client, Mode, Policy};
use atom_core::{Database, DatabaseId, Range, RouteHash};
use atom_lab::{Error, Result, first_schema};
use atom_router::{Config, MemoryStore, Router, Server};
use tokio::{net::TcpListener, time};

const USAGE: &str = "usage: atom-propagation [--instances N] [--runs N]";
const REGISTRATION_TIMEOUT: Duration = Duration::from_secs(60);

struct Options {
    instances: usize,
    runs: usize,
}

fn parse(args: &[String]) -> Result<Options> {
    let mut options = Options {
        instances: 4,
        runs: 100,
    };
    for pair in args.chunks(2) {
        let [flag, value] = pair else {
            return Err(Error::Usage(format!("{} has no value", pair[0])));
        };
        let count: usize = value
            .parse()
            .ok()
            .filter(|count| *count > 0)
            .ok_or_else(|| Error::Usage(format!("{value} is not a valid value for {flag}")))?;
        match flag.as_str() {
            "--instances" => options.instances = count,
            "--runs" => options.runs = count,
            _ => return Err(Error::Usage(format!("unknown flag {flag}"))),
        }
    }
    Ok(options)
}

fn database(name: &str) -> Database {
    Database {
        name: name.into(),
        url: format!("postgres://{name}").into(),
    }
}

async fn run(args: &[String]) -> Result<()> {
    let options = parse(args)?;
    let config = Config {
        ttl_ms: 5_000,
        margin_ms: 500,
    };
    let schema = first_schema(vec![database("a")], Vec::new())?;
    let router = Router::init(MemoryStore::new(), schema, config, 0)?;
    let server = Arc::new(Server::new(router));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?.to_string();
    let serving = Arc::clone(&server);
    tokio::spawn(async move { serving.serve(listener).await });

    let mut clients = Vec::with_capacity(options.instances);
    for _ in 0..options.instances {
        clients.push(
            Client::connect(
                &address,
                Mode::Push {
                    policy: Policy::Strict,
                },
            )
            .await?,
        );
    }
    let registered = async {
        while server.pushed_clients() < options.instances {
            time::sleep(Duration::from_millis(1)).await;
        }
    };
    if time::timeout(REGISTRATION_TIMEOUT, registered)
        .await
        .is_err()
    {
        return Err(Error::Usage("the clients did not all register".into()));
    }

    report("instances,run,propagation_us");
    for run in 1..=options.runs {
        // every run is a new version that moves the upper half between the two databases
        let current = server.schema();
        let next = atom_core::Version(current.version().0 + 1);
        let (schema, database) = if current.databases().len() < 2 {
            current.add_database(database("b"), next)
        } else {
            (current.clone(), DatabaseId(run % 2))
        };
        let schema = schema.assign(
            Range {
                first: RouteHash(1 << 63),
                last: RouteHash(u64::MAX),
            },
            database,
            next,
        )?;
        let sent = server.install(schema)?;
        let took = server.wait_until_acked(sent).await;
        report(&format!("{},{run},{}", options.instances, took.as_micros()));
    }
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match run(&args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            report_error(&atom_lab::describe(&error));
            if matches!(error, Error::Usage(_)) {
                report_error(USAGE);
            }
            ExitCode::FAILURE
        }
    }
}

#[allow(
    clippy::print_stdout,
    reason = "the binary's measurements are its output"
)]
fn report(line: &str) {
    println!("{line}");
}

#[allow(clippy::print_stderr, reason = "the binary's errors are its output")]
fn report_error(line: &str) {
    eprintln!("{line}");
}
