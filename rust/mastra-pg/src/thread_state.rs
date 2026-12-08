//! Per-thread, per-type JSON state in PostgreSQL. Ported from `ThreadStatePG` in `@mastra/pg`
//! (`storage/domains/thread-state`): one `mastra_thread_state` row per `(threadId, type)`.
//!
//! Upsert keeps `createdAt` and refreshes `updatedAt`. A stored JSON `null` reads back as absent,
//! matching the original `getState`, which returns `undefined` for null values.

use serde_json::Value;
use sqlx::{PgPool, Row, types::Json};
use thiserror::Error;

use crate::{
    workflow_json::{WorkflowJsonError, encode_pg_json},
    workflow_schema::valid_schema_name,
};

const TABLE: &str = "mastra_thread_state";

#[derive(Debug, Error)]
pub enum ThreadStateError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Json(#[from] WorkflowJsonError),
    #[error("stored thread state string is not JSON text")]
    ReparseJson(#[source] serde_json::Error),
    #[error("invalid PostgreSQL schema identifier")]
    InvalidSchema,
}

/// Creates the thread-state table in `schema` if it is missing. Safe to call on every start.
pub async fn initialize_thread_state_in(
    pool: &PgPool,
    schema: &str,
) -> Result<(), ThreadStateError> {
    if !valid_schema_name(schema) {
        return Err(ThreadStateError::InvalidSchema);
    }
    let table = qualified_table(schema);
    let mut tx = pool.begin().await?;
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtext('mastra_thread_state_schema'), hashtext($1))",
    )
    .bind(schema)
    .execute(&mut *tx)
    .await?;
    if schema != "public" {
        sqlx::query(&format!("CREATE SCHEMA IF NOT EXISTS \"{schema}\""))
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query(&format!(
        "CREATE TABLE IF NOT EXISTS {table} (\"threadId\" TEXT NOT NULL, \"type\" TEXT NOT NULL, \"value\" JSONB, \"createdAt\" TIMESTAMP NOT NULL, \"createdAtZ\" TIMESTAMPTZ DEFAULT NOW(), \"updatedAt\" TIMESTAMP NOT NULL, \"updatedAtZ\" TIMESTAMPTZ DEFAULT NOW(), PRIMARY KEY (\"threadId\", \"type\"))"
    ))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Thread-state reads and writes against one schema's `mastra_thread_state` table.
#[derive(Clone, Debug)]
pub struct ThreadStateStore {
    pool: PgPool,
    table: String,
}

impl ThreadStateStore {
    /// Binds the store to `schema`. The schema must already be initialized.
    pub fn new(pool: PgPool, schema: &str) -> Result<Self, ThreadStateError> {
        if !valid_schema_name(schema) {
            return Err(ThreadStateError::InvalidSchema);
        }
        Ok(Self {
            pool,
            table: qualified_table(schema),
        })
    }

    /// Reads the state for `(thread_id, kind)`. Absent rows and stored JSON `null` both return `None`.
    pub async fn get_state(
        &self,
        thread_id: &str,
        kind: &str,
    ) -> Result<Option<Value>, ThreadStateError> {
        let row = sqlx::query(&format!(
            "SELECT \"value\" FROM {} WHERE \"threadId\" = $1 AND \"type\" = $2 LIMIT 1",
            self.table
        ))
        .bind(thread_id)
        .bind(kind)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let value = row.try_get::<Option<Json<Value>>, _>("value")?;
        match value.map(|Json(value)| value) {
            None | Some(Value::Null) => Ok(None),
            // Mirrors the shipped reader, which JSON.parses any string the pg driver returns.
            Some(Value::String(text)) => serde_json::from_str(&text)
                .map(Some)
                .map_err(ThreadStateError::ReparseJson),
            Some(value) => Ok(Some(value)),
        }
    }

    /// Inserts or replaces the state for `(thread_id, kind)`. `createdAt` survives replacement.
    pub async fn set_state(
        &self,
        thread_id: &str,
        kind: &str,
        value: &Value,
    ) -> Result<(), ThreadStateError> {
        let encoded = encode_pg_json(value)?;
        sqlx::query(&format!(
            "INSERT INTO {table} (\"threadId\", \"type\", \"value\", \"createdAt\", \"createdAtZ\", \"updatedAt\", \"updatedAtZ\") \
             VALUES ($1, $2, $3::jsonb, (now() AT TIME ZONE 'UTC'), now(), (now() AT TIME ZONE 'UTC'), now()) \
             ON CONFLICT (\"threadId\", \"type\") DO UPDATE SET \"value\" = EXCLUDED.\"value\", \
             \"updatedAt\" = EXCLUDED.\"updatedAt\", \"updatedAtZ\" = EXCLUDED.\"updatedAtZ\"",
            table = self.table
        ))
        .bind(thread_id)
        .bind(kind)
        .bind(encoded)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Removes the state for `(thread_id, kind)`. Missing rows are not an error.
    pub async fn delete_state(&self, thread_id: &str, kind: &str) -> Result<(), ThreadStateError> {
        sqlx::query(&format!(
            "DELETE FROM {} WHERE \"threadId\" = $1 AND \"type\" = $2",
            self.table
        ))
        .bind(thread_id)
        .bind(kind)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

fn qualified_table(schema: &str) -> String {
    format!("\"{schema}\".\"{TABLE}\"")
}
