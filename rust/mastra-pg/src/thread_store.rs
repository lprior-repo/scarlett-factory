use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};
use sqlx::{PgExecutor, PgPool, Row, postgres::PgRow, types::Json};
use thiserror::Error;

const THREAD_TABLE: &str = "\"public\".\"mastra_threads\"";

const THREAD_COLUMNS: &str = r#"id, "resourceId", title, metadata,
    FLOOR(EXTRACT(EPOCH FROM COALESCE("createdAtZ", "createdAt" AT TIME ZONE 'UTC')) * 1000)::bigint AS created_at_ms,
    FLOOR(EXTRACT(EPOCH FROM COALESCE("updatedAtZ", "updatedAt" AT TIME ZONE 'UTC')) * 1000)::bigint AS updated_at_ms"#;

#[derive(Debug, Error)]
pub enum ThreadStoreError {
    #[error("PostgreSQL query failed for thread storage")]
    Database(#[from] sqlx::Error),
    #[error("thread metadata JSON could not be encoded or decoded")]
    Json(#[from] serde_json::Error),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Thread {
    pub id: String,
    pub resource_id: String,
    pub title: Option<String>,
    pub metadata: Value,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

pub async fn get_thread_by_id<'e, E>(
    executor: E,
    thread_id: &str,
    resource_id: Option<&str>,
) -> Result<Option<Thread>, ThreadStoreError>
where
    E: PgExecutor<'e>,
{
    let row =
        match resource_id {
            Some(resource) => sqlx::query(&format!(
                "SELECT {THREAD_COLUMNS} FROM {THREAD_TABLE} WHERE id = $1 AND \"resourceId\" = $2"
            ))
            .bind(thread_id)
            .bind(resource)
            .fetch_optional(executor)
            .await?,
            None => {
                sqlx::query(&format!(
                    "SELECT {THREAD_COLUMNS} FROM {THREAD_TABLE} WHERE id = $1"
                ))
                .bind(thread_id)
                .fetch_optional(executor)
                .await?
            }
        };
    row.as_ref().map(thread_from_row).transpose()
}

pub async fn patch_thread(
    pool: &PgPool,
    id: &str,
    title: Option<&str>,
    metadata: Option<Map<String, Value>>,
) -> Result<Option<Thread>, ThreadStoreError> {
    patch_thread_at(pool, now_epoch_ms(), id, title, metadata).await
}

pub async fn patch_thread_at(
    pool: &PgPool,
    now_ms: i64,
    id: &str,
    title: Option<&str>,
    metadata: Option<Map<String, Value>>,
) -> Result<Option<Thread>, ThreadStoreError> {
    let mut tx = pool.begin().await?;
    let thread = match metadata {
        None => write_thread(&mut *tx, id, title, None, now_ms).await?,
        Some(patch) => match lock_thread(&mut *tx, id).await? {
            None => return Ok(None),
            Some(existing) => {
                let merged = merge_metadata(existing.metadata, patch);
                write_thread(&mut *tx, id, title, Some(Value::Object(merged)), now_ms).await?
            }
        },
    };
    tx.commit().await?;
    Ok(thread)
}

async fn lock_thread<'e, E>(executor: E, id: &str) -> Result<Option<Thread>, ThreadStoreError>
where
    E: PgExecutor<'e>,
{
    let row = sqlx::query(&format!(
        "SELECT {THREAD_COLUMNS} FROM {THREAD_TABLE} WHERE id = $1 FOR UPDATE"
    ))
    .bind(id)
    .fetch_optional(executor)
    .await?;
    row.as_ref().map(thread_from_row).transpose()
}

async fn write_thread<'e, E>(
    executor: E,
    id: &str,
    title: Option<&str>,
    metadata: Option<Value>,
    now_ms: i64,
) -> Result<Option<Thread>, ThreadStoreError>
where
    E: PgExecutor<'e>,
{
    let row = sqlx::query(&format!(
        r#"UPDATE {THREAD_TABLE}
       SET
         title = COALESCE($1, title),
         metadata = COALESCE($2, metadata),
         "updatedAt" = to_timestamp($3::float8 / 1000.0) AT TIME ZONE 'UTC',
         "updatedAtZ" = to_timestamp($3::float8 / 1000.0)
       WHERE id = $4
       RETURNING {THREAD_COLUMNS}"#
    ))
    .bind(title)
    .bind(metadata.map(Json))
    .bind(now_ms as f64)
    .bind(id)
    .fetch_optional(executor)
    .await?;
    row.as_ref().map(thread_from_row).transpose()
}

fn merge_metadata(existing: Value, patch: Map<String, Value>) -> Map<String, Value> {
    let mut merged = match existing {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    merged.extend(patch);
    merged
}

fn thread_from_row(row: &PgRow) -> Result<Thread, ThreadStoreError> {
    let metadata: Option<Value> = row.try_get("metadata")?;
    let metadata = match metadata.unwrap_or(Value::Null) {
        Value::String(text) => serde_json::from_str(&text)?,
        other => other,
    };
    Ok(Thread {
        id: row.try_get("id")?,
        resource_id: row.try_get("resourceId")?,
        title: row.try_get("title")?,
        metadata,
        created_at_ms: row.try_get("created_at_ms")?,
        updated_at_ms: row.try_get("updated_at_ms")?,
    })
}

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        })
}
