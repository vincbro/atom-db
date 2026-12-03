//! What a push client that is cut off from the router does while a range moves.
//!
//! ```sh
//! atom-disconnect --policy strict --ttl-ms 5000 --runs 5
//! ```
//!
//! Starts a router, one client connected through a proxy and one connected directly, all
//! in this process, with the rows in memory. The proxy is cut and the upper half is moved
//! to a second database at once. The cut client goes on reading and writing that half
//! until a while after the move, and one line per run says how long the move waited for
//! it and what it answers after the routing had switched.

use std::{
    env,
    process::ExitCode,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use atom_client::{Client, Mode, Policy};
use atom_core::{Database, DatabaseId, Range, RouteHash, Version, checksum::Row};
use atom_lab::{Error, Result, first_schema};
use atom_router::{
    Config, MemoryData, MemoryStore, Router, Server,
    mover::{Mover, Report, Settings},
};
use tokio::{
    io,
    net::{TcpListener, TcpStream},
    task::JoinHandle,
    time,
};

const USAGE: &str = "usage: atom-disconnect [--policy strict|soft] [--ttl-ms N] [--runs N]";
const SOURCE: DatabaseId = DatabaseId(0);
const TARGET: DatabaseId = DatabaseId(1);
const MARGIN_MS: u32 = 500;
/// A hash in the half that moves.
const MOVED: RouteHash = RouteHash(u64::MAX);
/// How often the cut client reads and writes.
const EVERY: Duration = Duration::from_millis(1);
/// How long it goes on after the move is done.
const AFTER: Duration = Duration::from_secs(1);

#[derive(Clone, Copy)]
struct Options {
    policy: Policy,
    ttl_ms: u32,
    runs: u32,
}

/// What the cut client was answered, and the writes it was allowed to make.
#[derive(Default)]
struct Served {
    reads_after_switch: u64,
    stale_reads: u64,
    refused_writes: u64,
    stale_writes: u64,
    written: Vec<Row>,
}

fn parse(args: &[String]) -> Result<Options> {
    let mut options = Options {
        policy: Policy::Strict,
        ttl_ms: 5_000,
        runs: 5,
    };
    for pair in args.chunks(2) {
        let [flag, value] = pair else {
            return Err(Error::Usage(format!("{} has no value", pair[0])));
        };
        let bad = || Error::Usage(format!("{value} is not a valid value for {flag}"));
        match flag.as_str() {
            "--policy" if value == "strict" => options.policy = Policy::Strict,
            "--policy" if value == "soft" => options.policy = Policy::Soft,
            "--ttl-ms" => options.ttl_ms = value.parse().map_err(|_| bad())?,
            "--runs" => options.runs = value.parse().map_err(|_| bad())?,
            _ => return Err(bad()),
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

/// Forwards one connection to `router` until the task is aborted, which closes both ends
/// and the listener, so the client cannot get back.
async fn proxy(listener: TcpListener, router: String) {
    let Ok((mut inbound, _)) = listener.accept().await else {
        return;
    };
    let Ok(mut outbound) = TcpStream::connect(router).await else {
        return;
    };
    drop(listener);
    drop(io::copy_bidirectional(&mut inbound, &mut outbound).await);
}

/// One read and one write of the moved half. `switched` says the router's routing now
/// names the target for it.
async fn request(client: &Client, data: &MemoryData, switched: bool, answers: &mut Served) {
    if let Ok(database) = client.lookup(MOVED).await
        && switched
    {
        answers.reads_after_switch += 1;
        answers.stale_reads += u64::from(database == SOURCE);
    }
    let Ok(write) = client.write(MOVED).await else {
        answers.refused_writes += 1;
        return;
    };
    let key = u64::try_from(answers.written.len()).unwrap_or(u64::MAX);
    let row = Row {
        hash: MOVED,
        key,
        digest: key,
    };
    data.put(write.database(), row);
    answers.written.push(row);
    answers.stale_writes += u64::from(switched && write.database() == SOURCE);
}

async fn load(
    client: Client,
    server: Arc<Server<MemoryStore>>,
    data: Arc<MemoryData>,
    done: Arc<AtomicBool>,
) -> Served {
    let mut answers = Served::default();
    while !done.load(Ordering::SeqCst) {
        let switched = server.version() > Version(1);
        request(&client, &data, switched, &mut answers).await;
        time::sleep(EVERY).await;
    }
    answers
}

/// A router listening on loopback, and the task that serves it.
async fn start(ttl_ms: u32) -> Result<(Arc<Server<MemoryStore>>, String, JoinHandle<()>)> {
    let config = Config {
        ttl_ms,
        margin_ms: MARGIN_MS,
    };
    let schema = first_schema(vec![database("a")], vec![database("b")])?;
    let router = Router::init(MemoryStore::new(), schema, config, 0)?;
    let server = Arc::new(Server::new(router));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?.to_string();
    let serving = Arc::clone(&server);
    let task = tokio::spawn(async move { drop(serving.serve(listener).await) });
    Ok((server, address, task))
}

/// When run `number` cuts the link: after a whole lease, and then spread over one
/// renewal interval, so the runs between them cut just after a renewal and just before one.
fn cut_after(options: Options, number: u32) -> Duration {
    let ttl = Duration::from_millis(u64::from(options.ttl_ms));
    let spread = ttl / 3 * (number - 1) / options.runs;
    ttl + Duration::from_millis(50) + spread
}

async fn one_run(options: Options, number: u32) -> Result<(Report, Served, usize)> {
    let (server, address, serving) = start(options.ttl_ms).await?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let through = listener.local_addr()?.to_string();
    let link = tokio::spawn(proxy(listener, address.clone()));
    let mode = Mode::Push {
        policy: options.policy,
    };
    let cut = Client::connect(&through, mode).await?;
    let healthy = Client::connect(&address, mode).await?;
    let data = Arc::new(MemoryData::new());
    let done = Arc::new(AtomicBool::new(false));
    let loading = tokio::spawn(load(
        cut,
        Arc::clone(&server),
        Arc::clone(&data),
        Arc::clone(&done),
    ));

    time::sleep(cut_after(options, number)).await;
    link.abort();
    // longer than any lease here, so the move waits the lease out and does not give up
    let patience = Duration::from_millis(u64::from(options.ttl_ms) * 3);
    let settings = Settings {
        lock_timeout_ms: options.ttl_ms * 3,
        depth: 8,
        confirm_within: patience,
        ack_within: patience,
    };
    let upper_half = Range {
        first: RouteHash(1 << 63),
        last: RouteHash(u64::MAX),
    };
    let moved = Mover::new(&server, &*data, settings)
        .split(upper_half, SOURCE, TARGET)
        .await;
    time::sleep(AFTER).await;
    done.store(true, Ordering::SeqCst);
    let answers = loading
        .await
        .map_err(|_| Error::Usage("the load stopped early".into()))?;
    drop(healthy);
    serving.abort();

    let mut held = data.all(SOURCE);
    held.extend(data.all(TARGET));
    let lost = answers
        .written
        .iter()
        .filter(|row| !held.contains(row))
        .count();
    Ok((moved?, answers, lost))
}

async fn run(args: &[String]) -> Result<()> {
    let options = parse(args)?;
    let policy = match options.policy {
        Policy::Strict => "strict",
        Policy::Soft => "soft",
    };
    report(
        "policy,ttl_ms,run,wait_ms,reads_after_switch,stale_reads,writes,refused_writes,stale_writes,wrong_shard_writes,lost_writes",
    );
    for number in 1..=options.runs {
        let (moved, answers, lost) = one_run(options, number).await?;
        report(&format!(
            "{policy},{},{number},{},{},{},{},{},{},{},{lost}",
            options.ttl_ms,
            moved.confirm.as_millis(),
            answers.reads_after_switch,
            answers.stale_reads,
            answers.written.len(),
            answers.refused_writes,
            answers.stale_writes,
            moved.wrong_shard_writes,
        ));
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
