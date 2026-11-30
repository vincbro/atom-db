use std::sync::Arc;

use atom_core::RouteKey;
use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};

use crate::{
    customer::{self, CustomerId},
    error::{Error, Result},
    pools::Pools,
};

/// Newest sessions a read returns.
const SESSION_LIMIT: i64 = 50;

#[derive(Debug, Serialize, sqlx::FromRow)]
struct Vehicle {
    id: i64,
    plate: String,
}

#[derive(Debug, Serialize, sqlx::FromRow)]
struct Session {
    id: i64,
    vehicle_id: i64,
    started_ms: i64,
    ended_ms: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct StartSession {
    vehicle_id: i64,
}

#[derive(Debug, Serialize)]
struct Started {
    id: i64,
}

/// The API over `pools`. Every request names one customer, so it touches one database.
pub fn router<P: Pools>(pools: Arc<P>) -> Router {
    Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/customers/{customer}/vehicles", get(vehicles::<P>))
        .route(
            "/customers/{customer}/sessions",
            get(sessions::<P>).post(start_session::<P>),
        )
        .route(
            "/customers/{customer}/sessions/{session}/end",
            post(end_session::<P>),
        )
        .with_state(pools)
}

async fn vehicles<P: Pools>(
    State(pools): State<Arc<P>>,
    Path(customer): Path<i64>,
) -> Result<Json<Vec<Vehicle>>> {
    let hash = CustomerId(customer).route_hash();
    let rows = sqlx::query_as("SELECT id, plate FROM vehicles WHERE customer_id = $1 ORDER BY id")
        .bind(customer)
        .fetch_all(pools.pool(hash).await?)
        .await?;
    Ok(Json(rows))
}

async fn sessions<P: Pools>(
    State(pools): State<Arc<P>>,
    Path(customer): Path<i64>,
) -> Result<Json<Vec<Session>>> {
    let hash = CustomerId(customer).route_hash();
    let rows = sqlx::query_as(
        "SELECT id, vehicle_id, started_ms, ended_ms FROM parking_sessions \
         WHERE customer_id = $1 ORDER BY id DESC LIMIT $2",
    )
    .bind(customer)
    .bind(SESSION_LIMIT)
    .fetch_all(pools.pool(hash).await?)
    .await?;
    Ok(Json(rows))
}

async fn start_session<P: Pools>(
    State(pools): State<Arc<P>>,
    Path(customer): Path<i64>,
    Json(request): Json<StartSession>,
) -> Result<Json<Started>> {
    let hash = CustomerId(customer).route_hash();
    let writing = pools.writing(hash).await?;
    let (id,) = sqlx::query_as(
        "INSERT INTO parking_sessions (customer_id, vehicle_id, started_ms, route_hash) \
         VALUES ($1, $2, (extract(epoch FROM clock_timestamp()) * 1000)::bigint, $3) \
         RETURNING id",
    )
    .bind(customer)
    .bind(request.vehicle_id)
    .bind(customer::hash_column(hash))
    .fetch_one(writing.pool())
    .await?;
    Ok(Json(Started { id }))
}

async fn end_session<P: Pools>(
    State(pools): State<Arc<P>>,
    Path((customer, session)): Path<(i64, i64)>,
) -> Result<()> {
    let hash = CustomerId(customer).route_hash();
    let writing = pools.writing(hash).await?;
    let ended = sqlx::query(
        "UPDATE parking_sessions \
         SET ended_ms = (extract(epoch FROM clock_timestamp()) * 1000)::bigint \
         WHERE customer_id = $1 AND id = $2 AND ended_ms IS NULL",
    )
    .bind(customer)
    .bind(session)
    .execute(writing.pool())
    .await?;
    if ended.rows_affected() == 0 {
        return Err(Error::NoSuchSession);
    }
    Ok(())
}
