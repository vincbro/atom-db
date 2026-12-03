//! A line on a socket that starts a shard move on the router, so an experiment can move
//! a range at a chosen moment.
//!
//! One command per connection: `split FIRST LAST SOURCE TARGET`, with the hashes as
//! decimal numbers and the databases as ids. The answer is one line, `ok` and the
//! report's counts and step times in microseconds, or `error` and what went wrong.

use std::{sync::Arc, time::Duration};

use atom_api::PgData;
use atom_core::{DatabaseId, Range, RouteHash};
use atom_router::{
    Server, Store,
    mover::{Mover, Report, Settings},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
};

use crate::{Error, Result};

/// What the move waits for. A client that does not answer in this long fails the move.
const SETTINGS: Settings = Settings {
    lock_timeout_ms: 10_000,
    depth: 12,
    confirm_within: Duration::from_secs(10),
    ack_within: Duration::from_secs(10),
};
/// Connections to each database for the copy.
const CONNECTIONS: u32 = 8;

/// Runs the moves asked for on `listener` against `server`, one connection at a time.
pub async fn serve<S: Store + Send + 'static>(
    server: Arc<Server<S>>,
    listener: TcpListener,
) -> Result<()> {
    loop {
        let (stream, _) = listener.accept().await?;
        // a connection that fails only ends itself
        drop(handle(&server, stream).await);
    }
}

async fn handle<S: Store + Send + 'static>(server: &Server<S>, stream: TcpStream) -> Result<()> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).await?;
    let reply = match split(server, &line).await {
        Ok(report) => format!("ok {}\n", describe_report(&report)),
        Err(error) => format!("error {}\n", crate::describe(&error)),
    };
    reader.get_mut().write_all(reply.as_bytes()).await?;
    Ok(())
}

async fn split<S: Store + Send + 'static>(server: &Server<S>, line: &str) -> Result<Report> {
    let (range, source, target) = parse(line)?;
    let data = PgData::connect(&server.schema(), CONNECTIONS).await?;
    Ok(Mover::new(server, &data, SETTINGS)
        .split(range, source, target)
        .await?)
}

fn parse(line: &str) -> Result<(Range, DatabaseId, DatabaseId)> {
    let usage = || Error::Usage("usage: split FIRST LAST SOURCE TARGET".into());
    let words: Vec<&str> = line.split_whitespace().collect();
    let ["split", first, last, source, target] = words[..] else {
        return Err(usage());
    };
    let number = |text: &str| text.parse::<u64>().map_err(|_| usage());
    let range = Range {
        first: RouteHash(number(first)?),
        last: RouteHash(number(last)?),
    };
    let database = |text: &str| -> Result<DatabaseId> {
        let id = usize::try_from(number(text)?).map_err(|_| usage())?;
        Ok(DatabaseId(id))
    };
    Ok((range, database(source)?, database(target)?))
}

fn describe_report(report: &Report) -> String {
    let times = [
        ("copy", report.copy),
        ("confirm", report.confirm),
        ("compare", report.compare),
        ("locked", report.locked),
        ("acked", report.acked),
        ("prune", report.prune),
    ]
    .map(|(name, took)| format!("{name}_us={}", took.as_micros()));
    format!(
        "copied={} corrected={} wrong_shard_writes={} held_writes={} {}",
        report.copied,
        report.corrected,
        report.wrong_shard_writes,
        report.held_writes,
        times.join(" ")
    )
}

#[cfg(test)]
mod tests {
    use atom_core::Database;
    use atom_router::{Config, MemoryStore, MoveId, Router};
    use tokio::io::AsyncReadExt;

    use super::*;

    async fn ask(command: &str) -> String {
        let database = Database {
            name: "a".into(),
            url: "postgres://unused".into(),
        };
        let schema = crate::first_schema(vec![database], Vec::new()).unwrap();
        let config = Config {
            ttl_ms: 5_000,
            margin_ms: 500,
        };
        let router = Router::init(MemoryStore::new(), schema, config, 0).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(serve(Arc::new(Server::new(router)), listener));
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream.write_all(command.as_bytes()).await.unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).await.unwrap();
        reply
    }

    #[tokio::test]
    async fn a_bad_command_is_answered_with_an_error_line() {
        let reply = ask("move 1 2 3 4\n").await;
        assert!(
            reply.starts_with("error usage: split FIRST LAST SOURCE TARGET"),
            "the usage comes back on one line, got {reply:?}"
        );
        assert!(reply.ends_with('\n'), "and it is one line");
    }

    #[test]
    fn a_report_is_one_line_of_counts_and_microseconds() {
        let range = Range {
            first: RouteHash(0),
            last: RouteHash(9),
        };
        let report = Report {
            id: MoveId(1),
            moved: range,
            copied: 7,
            corrected: 2,
            wrong_shard_writes: 3,
            held_writes: 4,
            copy: Duration::from_micros(10),
            confirm: Duration::from_micros(20),
            compare: Duration::from_micros(30),
            locked: Duration::from_micros(40),
            acked: Duration::from_micros(50),
            prune: Duration::from_micros(60),
        };
        assert_eq!(
            describe_report(&report),
            "copied=7 corrected=2 wrong_shard_writes=3 held_writes=4 copy_us=10 confirm_us=20 compare_us=30 locked_us=40 acked_us=50 prune_us=60",
            "every count and step, in a fixed order"
        );
    }

    #[test]
    fn a_split_command_is_parsed() {
        let (range, source, target) = parse("split 100 200 0 1\n").unwrap();
        assert_eq!(range.first, RouteHash(100), "first hash");
        assert_eq!(range.last, RouteHash(200), "last hash");
        assert_eq!(
            (source, target),
            (DatabaseId(0), DatabaseId(1)),
            "databases"
        );
    }

    #[test]
    fn anything_else_is_a_usage_error() {
        for line in [
            "",
            "split 1 2 3",
            "move 1 2 3 4",
            "split a 2 3 4",
            "split 1 2 3 4 5",
        ] {
            assert!(
                matches!(parse(line), Err(Error::Usage(_))),
                "{line:?} is refused"
            );
        }
    }
}
