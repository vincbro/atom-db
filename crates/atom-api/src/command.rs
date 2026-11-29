use std::{
    net::SocketAddr,
    num::{NonZeroU32, NonZeroUsize},
    str::FromStr,
};

use crate::seed::Config;

mod error;
pub use error::{Error, Result};

/// What the binary prints after an error in its arguments.
pub const USAGE: &str = "usage:\n  atom-api serve --database-url URL [--listen ADDR] [--connections N]\n  atom-api serve --routing push|pull --router ADDR [--listen ADDR] [--connections N] [--pull-connections N]\n  atom-api seed --database-url URL [--seed N] [--customers N] [--sessions-per-customer N]";

/// How many connections a pull client keeps to the router.
const DEFAULT_PULL_CONNECTIONS: NonZeroUsize = NonZeroUsize::new(16).expect("16 is not zero");

/// How the API finds the database of a customer: the three systems of the comparison.
#[derive(Debug, PartialEq, Eq)]
pub enum System {
    /// One database, no routing.
    Single { database_url: Box<str> },
    /// The router pushes every new schema to the API.
    Push { router: Box<str> },
    /// The API checks its version with the router before every request.
    Pull {
        router: Box<str>,
        connections: NonZeroUsize,
    },
}

/// What the binary was asked to do.
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Serve {
        system: System,
        listen: SocketAddr,
        /// The size of the connection pool to each database.
        connections: u32,
    },
    Seed {
        database_url: Box<str>,
        config: Config,
    },
}

impl Command {
    /// Reads `serve` or `seed` and its `--flag value` pairs.
    pub fn parse(args: &[String]) -> Result<Self> {
        let [command, flags @ ..] = args else {
            return Err(Error::NoCommand);
        };
        let mut database_url = None;
        let mut routing = None;
        let mut router = None;
        let mut pull_connections = DEFAULT_PULL_CONNECTIONS;
        let mut listen = SocketAddr::from(([0, 0, 0, 0], 3000));
        let mut connections = 32;
        let mut config = Config::default();
        for pair in flags.chunks(2) {
            let [flag, value] = pair else {
                return Err(Error::MissingValue(pair[0].as_str().into()));
            };
            match flag.as_str() {
                "--database-url" => database_url = Some(value.as_str().into()),
                "--routing" => routing = Some(value.as_str()),
                "--router" => router = Some(value.as_str().into()),
                "--pull-connections" => pull_connections = number(flag, value)?,
                "--listen" => listen = number(flag, value)?,
                "--connections" => connections = positive(flag, value)?,
                "--seed" => config.seed = number(flag, value)?,
                "--customers" => config.customers = positive(flag, value)?,
                "--sessions-per-customer" => config.sessions_per_customer = positive(flag, value)?,
                _ => return Err(Error::UnknownFlag(flag.as_str().into())),
            }
        }
        match command.as_str() {
            "serve" => {
                let system = match (routing.unwrap_or("single"), router) {
                    ("single", _) => System::Single {
                        database_url: database_url.ok_or(Error::MissingDatabaseUrl)?,
                    },
                    ("push", Some(router)) => System::Push { router },
                    ("pull", Some(router)) => System::Pull {
                        router,
                        connections: pull_connections,
                    },
                    ("push" | "pull", None) => return Err(Error::MissingRouter),
                    (other, _) => {
                        return Err(Error::InvalidValue {
                            flag: "--routing".into(),
                            value: other.into(),
                        });
                    }
                };
                Ok(Self::Serve {
                    system,
                    listen,
                    connections,
                })
            }
            "seed" => Ok(Self::Seed {
                database_url: database_url.ok_or(Error::MissingDatabaseUrl)?,
                config,
            }),
            _ => Err(Error::UnknownCommand(command.as_str().into())),
        }
    }
}

fn number<T: FromStr>(flag: &str, value: &str) -> Result<T> {
    value.parse().map_err(|_| Error::InvalidValue {
        flag: flag.into(),
        value: value.into(),
    })
}

/// A count that must be at least 1: a pool of no connections or a database of no customers is a mistake.
fn positive(flag: &str, value: &str) -> Result<u32> {
    number::<NonZeroU32>(flag, value).map(NonZeroU32::get)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(words: &str) -> Vec<String> {
        words.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn seed_reads_its_flags() {
        let command = Command::parse(&args(
            "seed --database-url postgres://x --seed 9 --customers 500",
        ))
        .expect("valid");
        assert_eq!(
            command,
            Command::Seed {
                database_url: "postgres://x".into(),
                config: Config {
                    seed: 9,
                    customers: 500,
                    ..Config::default()
                },
            },
            "unset flags keep their defaults"
        );
    }

    #[test]
    fn bad_input_is_an_error_not_a_panic() {
        for bad in [
            "",
            "serve",
            "serve --database-url",
            "serve --database-url x --listen nowhere",
            "serve --database-url x --connections 0",
            "serve --routing push",
            "serve --routing pull --router x --pull-connections 0",
            "serve --routing sideways --router x",
            "serve --routing single",
            "seed --database-url x --customers many",
            "seed --database-url x --customers 0",
            "seed --database-url x --sessions-per-customer 0",
            "seed --database-url x --colour red",
            "drop --database-url x",
        ] {
            assert!(Command::parse(&args(bad)).is_err(), "{bad:?} is refused");
        }
    }
}
