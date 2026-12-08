//! Thread-scoped state rows (`mastra_thread_state`), keyed by `(threadId, type)`.
//!
//! Mirrors `ThreadStatePG` in `@mastra/pg/dist/index.js:26872-27025`: a read maps a stored null to
//! absence, a write upserts the value and only refreshes `updatedAt*` on conflict, and a delete
//! removes the row.

use chrono::{SecondsFormat, Utc};
use serde_json::Value;
use sqlx::PgPool;
use thiserror::Error;

use crate::workflow_json::{WorkflowJsonError, encode_pg_json};
use crate::workflow_schema::valid_schema_name;

#[derive(Debug, Error)]
pub enum ThreadStateError {
    #[error("PostgreSQL thread state operation failed")]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Encode(#[from] WorkflowJsonError),
    #[error("invalid PostgreSQL schema identifier")]
    InvalidSchema,
}

/// Reads the state value for a thread and type; a stored JSON null reads as absent.
pub async fn get_thread_state(
    pool: &PgPool,
    schema: &str,
    thread_id: &str,
    state_type: &str,
) -> Result<Option<Value>, ThreadStateError> {
    let table = qualified_table(schema)?;
    let query =
        format!("SELECT \"value\" FROM {table} WHERE \"threadId\" = $1 AND \"type\" = $2 LIMIT 1");
    let value: Option<Option<Value>> = sqlx::query_scalar(&query)
        .bind(thread_id)
        .bind(state_type)
        .fetch_optional(pool)
        .await?;
    Ok(value.flatten().filter(|value| !value.is_null()))
}

/// Upserts the state value for a thread and type. `created*` is set on insert only.
pub async fn set_thread_state(
    pool: &PgPool,
    schema: &str,
    thread_id: &str,
    state_type: &str,
    value: &Value,
) -> Result<(), ThreadStateError> {
    let table = qualified_table(schema)?;
    let encoded = encode_pg_json(value)?;
    let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let query = format!(
        "INSERT INTO {table} (\"threadId\", \"type\", \"value\", \"createdAt\", \"createdAtZ\", \"updatedAt\", \"updatedAtZ\") \
         VALUES ($1, $2, $3::jsonb, $4::timestamp, $4::timestamptz, $4::timestamp, $4::timestamptz) \
         ON CONFLICT (\"threadId\", \"type\") DO UPDATE SET \
           \"value\" = EXCLUDED.\"value\", \
           \"updatedAt\" = EXCLUDED.\"updatedAt\", \
           \"updatedAtZ\" = EXCLUDED.\"updatedAtZ\""
    );
    sqlx::query(&query)
        .bind(thread_id)
        .bind(state_type)
        .bind(encoded)
        .bind(now)
        .execute(pool)
        .await?;
    Ok(())
}

/// Removes the state row for a thread and type; a missing row is not an error.
pub async fn delete_thread_state(
    pool: &PgPool,
    schema: &str,
    thread_id: &str,
    state_type: &str,
) -> Result<(), ThreadStateError> {
    let table = qualified_table(schema)?;
    let query = format!("DELETE FROM {table} WHERE \"threadId\" = $1 AND \"type\" = $2");
    sqlx::query(&query)
        .bind(thread_id)
        .bind(state_type)
        .execute(pool)
        .await?;
    Ok(())
}

fn qualified_table(schema: &str) -> Result<String, ThreadStateError> {
    if !valid_schema_name(schema) {
        return Err(ThreadStateError::InvalidSchema);
    }
    Ok(format!("\"{schema}\".\"mastra_thread_state\""))
}
