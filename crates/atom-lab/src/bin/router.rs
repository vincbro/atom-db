//! The router as a process: a SQLite file for its state and a TCP socket for clients.
//!
//! ```sh
//! atom-router --listen 0.0.0.0:7000 --store router.db \
//!     --database a=postgres://atom:atom@db:5432/atom
//! ```
//!
//! The first start builds version 1 from the `--database` flags, one equal part of
//! the hash space for each, and adds each `--spare` as a database that owns nothing yet.
//! Every later start reads the store and ignores them. With `--admin ADDR` a line
//! `split FIRST LAST SOURCE TARGET` on that address moves a range between two databases.

use std::{env, net::SocketAddr, path::PathBuf, process::ExitCode, sync::Arc};

use atom_core::Database;
use atom_lab::{Error, Result, admin, first_schema};
use atom_router::{Config, Router, Server, SqliteStore, router};
use tokio::net::TcpListener;

const USAGE: &str = "usage: atom-router [--listen ADDR] [--store PATH] [--ttl-ms N] [--margin-ms N] [--admin ADDR] [--spare NAME=URL]... --database NAME=URL...";

struct Options {
    listen: SocketAddr,
    store: PathBuf,
    config: Config,
    databases: Vec<Database>,
    spares: Vec<Database>,
    admin: Option<SocketAddr>,
}

fn database(value: &str) -> Option<Database> {
    let (name, url) = value.split_once('=')?;
    Some(Database {
        name: name.into(),
        url: url.into(),
    })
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
        spares: Vec::new(),
        admin: None,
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
            "--admin" => options.admin = Some(value.parse().map_err(|_| bad())?),
            // an empty value is no database, so a compose file can leave one unset
            "--database" | "--spare" if value.is_empty() => {}
            "--database" => options.databases.push(database(value).ok_or_else(bad)?),
            "--spare" => options.spares.push(database(value).ok_or_else(bad)?),
            _ => return Err(Error::Usage(format!("unknown flag {flag}"))),
        }
    }
    Ok(options)
}

fn open(options: &Options) -> Result<Router<SqliteStore>> {
    let store = SqliteStore::open(&options.store)?;
    match Router::open(store, options.config, 0) {
        Err(router::Error::NotInitialised) => {
            let schema = first_schema(options.databases.clone(), options.spares.clone())?;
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
    let server = Arc::new(Server::new(router));
    if let Some(admin) = options.admin {
        let admin = TcpListener::bind(admin).await?;
        tokio::spawn(admin::serve(Arc::clone(&server), admin));
    }
    server.serve(listener).await?;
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
