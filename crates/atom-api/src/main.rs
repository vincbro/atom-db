use std::{env, net::SocketAddr, process::ExitCode, sync::Arc};

use atom_api::{Command, Error, Pools, Routed, Single, app, command, command::System, seed};
use atom_client::{Client, Mode};
use sqlx::postgres::PgPoolOptions;
use tokio::{net::TcpListener, signal};

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    match run(&args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            report_error(&error.to_string());
            if matches!(error, Error::Command(_)) {
                report_error(command::USAGE);
            }
            ExitCode::FAILURE
        }
    }
}

async fn run(args: &[String]) -> Result<(), Error> {
    match Command::parse(args)? {
        Command::Seed {
            database_url,
            config,
        } => {
            let pool = PgPoolOptions::new().connect(&database_url).await?;
            let summary = seed::run(&pool, config).await?;
            report(&format!("{summary:?}"));
        }
        Command::Serve {
            system,
            listen,
            connections,
        } => match system {
            System::Single { database_url } => {
                let pool = PgPoolOptions::new()
                    .max_connections(connections)
                    .connect(&database_url)
                    .await?;
                serve(listen, Single::new(pool)).await?;
            }
            System::Push { router, policy } => {
                let client = Client::connect(&router, Mode::Push { policy }).await?;
                serve(listen, Routed::connect(client, connections).await?).await?;
            }
            System::Pull {
                router,
                connections: pull_connections,
            } => {
                let mode = Mode::Pull {
                    connections: pull_connections,
                };
                let client = Client::connect(&router, mode).await?;
                serve(listen, Routed::connect(client, connections).await?).await?;
            }
        },
    }
    Ok(())
}

async fn serve<P: Pools>(listen: SocketAddr, pools: P) -> Result<(), Error> {
    let listener = TcpListener::bind(listen).await?;
    axum::serve(listener, app::router(Arc::new(pools)))
        .with_graceful_shutdown(async {
            drop(signal::ctrl_c().await);
        })
        .await?;
    Ok(())
}

#[allow(clippy::print_stdout, reason = "the binary's result is its output")]
fn report(line: &str) {
    println!("{line}");
}

#[allow(clippy::print_stderr, reason = "the binary's errors are its output")]
fn report_error(line: &str) {
    eprintln!("{line}");
}
