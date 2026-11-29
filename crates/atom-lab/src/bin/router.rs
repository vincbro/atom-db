//! The router as a process: a SQLite file for its state and a TCP socket for clients.
//!
//! ```sh
//! atom-router --listen 0.0.0.0:7000 --store router.db \
//!     --database a=postgres://atom:atom@db:5432/atom
//! ```
//!
//! The first start builds version 1 from the `--database` flags, one equal part of
//! the hash space for each. Every later start reads the store and ignores them.

use std::{env, net::SocketAddr, path::PathBuf, process::ExitCode};

use atom_core::Database;
use atom_lab::{Error, Result, first_schema};
use atom_router::{Config, Router, Server, SqliteStore, router};
use tokio::net::TcpListener;

const USAGE: &str = "usage: atom-router [--listen ADDR] [--store PATH] [--ttl-ms N] [--margin-ms N] --database NAME=URL...";

struct Options {
    listen: SocketAddr,
    store: PathBuf,
    config: Config,
    databases: Vec<Database>,
}

fn parse(args: &[String]) -> Result<Options> {
    let mut options = Options {
        listen: SocketAddr::from(([0, 0, 0, 0], 7000)),
        store: PathBuf::from("router.db"),
        config: Config {
            ttl_ms: 5_000,
            margin_ms: 500,
        },
        databases: Vec::new(),
    };
    for pair in args.chunks(2) {
        let [flag, value] = pair else {
            return Err(Error::Usage(format!("{} has no value", pair[0])));
        };
        let bad = || Error::Usage(format!("{value} is not a valid value for {flag}"));
        match flag.as_str() {
            "--listen" => options.listen = value.parse().map_err(|_| bad())?,
            "--store" => options.store = PathBuf::from(value),
            "--ttl-ms" => options.config.ttl_ms = value.parse().map_err(|_| bad())?,
            "--margin-ms" => options.config.margin_ms = value.parse().map_err(|_| bad())?,
            "--database" => {
                let (name, url) = value.split_once('=').ok_or_else(bad)?;
                options.databases.push(Database {
                    name: name.into(),
                    url: url.into(),
                });
            }
            _ => return Err(Error::Usage(format!("unknown flag {flag}"))),
        }
    }
    Ok(options)
}

fn open(options: &Options) -> Result<Router<SqliteStore>> {
    let store = SqliteStore::open(&options.store)?;
    match Router::open(store, options.config, 0) {
        Err(router::Error::NotInitialised) => {
            let schema = first_schema(options.databases.clone())?;
            let store = SqliteStore::open(&options.store)?;
            Ok(Router::init(store, schema, options.config, 0)?)
        }
        other => Ok(other?),
    }
}

async fn run(args: &[String]) -> Result<()> {
    let options = parse(args)?;
    let router = open(&options)?;
    report(&format!(
        "router at version {} on {}",
        router.schema().version().0,
        options.listen
    ));
    let listener = TcpListener::bind(options.listen).await?;
    Server::new(router).serve(listener).await?;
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

#[allow(clippy::print_stdout, reason = "the binary's status is its output")]
fn report(line: &str) {
    println!("{line}");
}

#[allow(clippy::print_stderr, reason = "the binary's errors are its output")]
fn report_error(line: &str) {
    eprintln!("{line}");
}
