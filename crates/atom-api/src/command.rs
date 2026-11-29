use std::{net::SocketAddr, num::NonZeroU32, str::FromStr};

use crate::seed::Config;

mod error;
pub use error::{Error, Result};

/// What the binary prints after an error in its arguments.
pub const USAGE: &str = "usage:\n  atom-api serve --database-url URL [--listen ADDR] [--connections N]\n  atom-api seed --database-url URL [--seed N] [--customers N] [--sessions-per-customer N]";

/// What the binary was asked to do.
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Serve {
        database_url: Box<str>,
        listen: SocketAddr,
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
        let mut listen = SocketAddr::from(([0, 0, 0, 0], 3000));
        let mut connections = 32;
        let mut config = Config::default();
        for pair in flags.chunks(2) {
            let [flag, value] = pair else {
                return Err(Error::MissingValue(pair[0].as_str().into()));
            };
            match flag.as_str() {
                "--database-url" => database_url = Some(value.as_str().into()),
                "--listen" => listen = number(flag, value)?,
                "--connections" => connections = positive(flag, value)?,
                "--seed" => config.seed = number(flag, value)?,
                "--customers" => config.customers = positive(flag, value)?,
                "--sessions-per-customer" => config.sessions_per_customer = positive(flag, value)?,
                _ => return Err(Error::UnknownFlag(flag.as_str().into())),
            }
        }
        let database_url = database_url.ok_or(Error::MissingDatabaseUrl)?;
        match command.as_str() {
            "serve" => Ok(Self::Serve {
                database_url,
                listen,
                connections,
            }),
            "seed" => Ok(Self::Seed {
                database_url,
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
