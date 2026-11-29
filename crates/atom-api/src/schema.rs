use sqlx::PgPool;

use crate::error::Result;

/// Drops the tables if they exist.
pub async fn drop_all(pool: &PgPool) -> Result<()> {
    sqlx::raw_sql(
        "DROP TABLE IF EXISTS parking_sessions, vehicles, customers; \
         DROP SEQUENCE IF EXISTS parking_session_ids;",
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Creates the tables, which must not exist yet.
pub async fn create(pool: &PgPool) -> Result<()> {
    sqlx::raw_sql(include_str!("schema.sql"))
        .execute(pool)
        .await?;
    Ok(())
}
