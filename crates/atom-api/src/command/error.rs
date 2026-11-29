use std::result;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("no command")]
    NoCommand,
    #[error("unknown command {0}")]
    UnknownCommand(Box<str>),
    #[error("unknown flag {0}")]
    UnknownFlag(Box<str>),
    #[error("{0} has no value")]
    MissingValue(Box<str>),
    #[error("{value} is not a valid value for {flag}")]
    InvalidValue { flag: Box<str>, value: Box<str> },
    #[error("--database-url is required")]
    MissingDatabaseUrl,
    #[error("--router is required with --routing push and --routing pull")]
    MissingRouter,
}

pub type Result<T> = result::Result<T, Error>;
