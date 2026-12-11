//! Thread adapter for `public.mastra_threads`, ported from `@mastra/pg` (`dist/index.js`):
//! `#getThreadById` (13781), `mergeMetadata` (13395), `#toThread` (14031), `#lockThread`
//! (14041), `#writeThread` (14055) and the metadata branch of `updateThread` (14114). The
//! partial-update entry point is `patchThread` (`@mastra/core/dist/run-registry-CCh16a_c.js:41819`),
//! which delegates to `updateThread` when the storage supports partial updates.
//!
//! Timestamps follow `om_record.rs`: each instant is written as the `timestamp` wall clock and the
//! `timestamptz` `...Z` column, and read back as epoch milliseconds.

use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};
use sqlx::{PgExecutor, PgPool, Row, postgres::PgRow, types::Json};
use thiserror::Error;

const THREAD_TABLE: &str = "\"public\".\"mastra_threads\"";

/// Columns read back for a thread, shared by the lookup, the lock and the write's `RETURNING`.
/// `createdAtZ || createdAt` and `updatedAtZ || updatedAt` in `#toThread` (dist 14031).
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

/// A stored thread, as `#toThread` (`dist/index.js:14031`) returns it.
#[derive(Clone, Debug, PartialEq)]
pub struct Thread {
    pub id: String,
    pub resource_id: String,
    pub title: Option<String>,
    pub metadata: Value,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// `getThreadById` (`dist/index.js:13781`). A `resource_id` adds the `"resourceId"` predicate.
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

/// `patchThread` (`run-registry-CCh16a_c.js:41819`) on the `updateThread` path of
/// `dist/index.js:14114`: `title` is written only when `Some` (`COALESCE`), `metadata` is merged
/// over the stored metadata at top level under the thread's row lock. `updatedAt` is always
/// bumped. Returns `None` when no thread has `id`, and then writes nothing.
///
/// Dist throws `Thread <id> not found` (`USER`) in that case; this port reports it as `None`.
pub async fn patch_thread(
    pool: &PgPool,
    id: &str,
    title: Option<&str>,
    metadata: Option<Map<String, Value>>,
) -> Result<Option<Thread>, ThreadStoreError> {
    patch_thread_at(pool, now_epoch_ms(), id, title, metadata).await
}

/// `patch_thread` with the `updatedAt` stamp supplied by the caller (`now_ms`, epoch milliseconds).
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

/// `#lockThread` (`dist/index.js:14041`) with `{id}` only, as `updateThread` calls it.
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

/// `#writeThread` (`dist/index.js:14055`). `metadata` is `None` when it must stay untouched.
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

/// `mergeMetadata` (`dist/index.js:13395`): a non-object existing value starts from `{}`, then the
/// patch's top-level keys overwrite existing ones and new keys are appended.
fn merge_metadata(existing: Value, patch: Map<String, Value>) -> Map<String, Value> {
    let mut merged = match existing {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    merged.extend(patch);
    merged
}

/// `#toThread` (`dist/index.js:14031`), including the `JSON.parse` of a metadata value that the
/// driver returns as a string.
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
