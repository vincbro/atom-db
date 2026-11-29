use std::{io, result};

use atom_client::client;
use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};

use crate::command;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("database: {0}")]
    Database(#[from] sqlx::Error),
    #[error("io: {0}")]
    Io(#[from] io::Error),
    #[error(transparent)]
    Command(#[from] command::Error),
    #[error("routing: {0}")]
    Routing(#[from] client::Error),
    #[error("the routing schema names database {0}, which has no pool")]
    NoPool(usize),
    #[error("no such session")]
    NoSuchSession,
}

pub type Result<T> = result::Result<T, Error>;

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let status = match self {
            Self::NoSuchSession => StatusCode::NOT_FOUND,
            Self::Command(_) => StatusCode::BAD_REQUEST,
            Self::Routing(_) => StatusCode::SERVICE_UNAVAILABLE,
            Self::Database(_) | Self::Io(_) | Self::NoPool(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        (status, self.to_string()).into_response()
    }
}
