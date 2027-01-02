use super::memory_api::MemoryScope;
use serde_json::{Map, Value};
use sqlx::{PgExecutor, PgPool, Row, postgres::PgRow, types::Json};
use thiserror::Error;

const THREAD_TABLE: &str = "\"public\".\"scarlett_threads\"";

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
    read_thread(executor, thread_id, resource_id, false).await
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
    if metadata.is_none() {
        return write_thread(pool, id, title, None, now_ms).await;
    }
    patch_thread_planned(pool, now_ms, id, None, |_| {
        Ok::<_, ThreadStoreError>((title.map(str::to_owned), metadata))
    })
    .await
}

pub async fn patch_thread_tenant_scoped_at<E, F>(
    pool: &PgPool,
    now_ms: i64,
    id: &str,
    resource_id: &str,
    scope: &MemoryScope,
    plan: F,
) -> Result<Option<Thread>, E>
where
    E: From<ThreadStoreError>,
    F: FnOnce(&Thread) -> Result<(Option<String>, Option<Map<String, Value>>), E>,
{
    let mut tx = pool.begin().await.map_err(ThreadStoreError::from)?;
    let result = patch_thread_tenant_scoped_at_in(&mut tx, now_ms, id, resource_id, scope, plan).await?;
    tx.commit().await.map_err(ThreadStoreError::from)?;
    Ok(result)
}

pub async fn patch_thread_scoped_at<E, F>(
    pool: &PgPool,
    now_ms: i64,
    id: &str,
    resource_id: &str,
    plan: F,
) -> Result<Option<Thread>, E>
where
    E: From<ThreadStoreError>,
    F: FnOnce(&Thread) -> Result<(Option<String>, Option<Map<String, Value>>), E>,
{
    patch_thread_planned(pool, now_ms, id, Some(resource_id), plan).await
}

pub async fn patch_thread_tenant_scoped_at_in<E, F>(
    tx: &mut sqlx::PgConnection,
    now_ms: i64,
    id: &str,
    resource_id: &str,
    scope: &MemoryScope,
    plan: F,
) -> Result<Option<Thread>, E>
where
    E: From<ThreadStoreError>,
    F: FnOnce(&Thread) -> Result<(Option<String>, Option<Map<String, Value>>), E>,
{
    let Some(existing) = read_thread_tenant(&mut *tx, id, resource_id, scope, true)
        .await
        .map_err(E::from)?
    else {
        return Ok(None);
    };
    let (title, patch) = plan(&existing)?;
    let metadata = patch.map(|patch| Value::Object(merge_metadata(existing.metadata, patch)));
    let thread = write_thread_tenant(
        &mut *tx,
        id,
        resource_id,
        scope,
        title.as_deref(),
        metadata,
        now_ms,
    )
    .await
    .map_err(E::from)?;
    Ok(thread)
}

async fn patch_thread_planned<E, F>(
    pool: &PgPool,
    now_ms: i64,
    id: &str,
    resource_id: Option<&str>,
    plan: F,
) -> Result<Option<Thread>, E>
where
    E: From<ThreadStoreError>,
    F: FnOnce(&Thread) -> Result<(Option<String>, Option<Map<String, Value>>), E>,
{
    let mut tx = pool.begin().await.map_err(ThreadStoreError::from)?;
    let Some(existing) = read_thread(&mut *tx, id, resource_id, true)
        .await
        .map_err(E::from)?
    else {
        return Ok(None);
    };
    let (title, patch) = plan(&existing)?;
    let metadata = patch.map(|patch| Value::Object(merge_metadata(existing.metadata, patch)));
    let thread = write_thread(&mut *tx, id, title.as_deref(), metadata, now_ms)
        .await
        .map_err(E::from)?;
    tx.commit().await.map_err(ThreadStoreError::from)?;
    Ok(thread)
}

async fn read_thread_tenant<'e, E>(
    executor: E,
    id: &str,
    resource_id: &str,
    scope: &MemoryScope,
    lock: bool,
) -> Result<Option<Thread>, ThreadStoreError>
where
    E: PgExecutor<'e>,
{
    let suffix = if lock { " FOR UPDATE" } else { "" };
    let row = sqlx::query(&format!(
        r#"SELECT {THREAD_COLUMNS} FROM {THREAD_TABLE} WHERE id = $1 AND "resourceId" = $2 AND org_id = $3 AND project_id = $4{suffix}"#
    ))
    .bind(id)
    .bind(resource_id)
    .bind(scope.org_id())
    .bind(scope.project_id())
    .fetch_optional(executor)
    .await?;
    row.as_ref().map(thread_from_row).transpose()
}

async fn read_thread<'e, E>(
    executor: E,
    id: &str,
    resource_id: Option<&str>,
    lock: bool,
) -> Result<Option<Thread>, ThreadStoreError>
where
    E: PgExecutor<'e>,
{
    let suffix = if lock { " FOR UPDATE" } else { "" };
    let row = sqlx::query(&format!(
        r#"SELECT {THREAD_COLUMNS} FROM {THREAD_TABLE} WHERE id = $1 AND ($2::text IS NULL OR "resourceId" = $2){suffix}"#
    ))
    .bind(id)
    .bind(resource_id)
    .fetch_optional(executor)
    .await?;
    row.as_ref().map(thread_from_row).transpose()
}

async fn write_thread_tenant<'e, E>(
    executor: E,
    id: &str,
    resource_id: &str,
    scope: &MemoryScope,
    title: Option<&str>,
    metadata: Option<Value>,
    now_ms: i64,
) -> Result<Option<Thread>, ThreadStoreError>
where
    E: PgExecutor<'e>,
{
    let row = sqlx::query(&format!(
        r#"UPDATE {THREAD_TABLE}
       SET title = COALESCE($1, title), metadata = COALESCE($2, metadata),
         "updatedAt" = to_timestamp($3::float8 / 1000.0) AT TIME ZONE 'UTC',
         "updatedAtZ" = to_timestamp($3::float8 / 1000.0)
       WHERE id = $4 AND "resourceId" = $5 AND org_id = $6 AND project_id = $7
       RETURNING {THREAD_COLUMNS}"#
    ))
    .bind(title)
    .bind(metadata.map(Json))
    .bind(now_ms as f64)
    .bind(id)
    .bind(resource_id)
    .bind(scope.org_id())
    .bind(scope.project_id())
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
    crate::runtime_time::unix_epoch_millis()
}
