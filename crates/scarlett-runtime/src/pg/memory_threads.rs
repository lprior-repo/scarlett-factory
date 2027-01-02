use serde_json::{Map, Value};
use sqlx::{PgPool, Postgres, Row, Transaction, postgres::PgRow};
use thiserror::Error;

use crate::pg::workflow_write_fence::{RunWriteFence, WorkflowWriteFenceError, assert_claim_fence};

pub(crate) const THREADS: &str = "public.scarlett_threads";
pub(crate) const MESSAGES: &str = "public.scarlett_messages";
pub(crate) const FENCES: &str = "public.scarlett_memory_run_fences";
pub(crate) const THREAD_COLUMNS: &str = r#"id, "resourceId", title, metadata,
    to_char(COALESCE("createdAtZ" AT TIME ZONE 'UTC', "createdAt"), 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS created_at,
    to_char(COALESCE("updatedAtZ" AT TIME ZONE 'UTC', "updatedAt"), 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS updated_at"#;

#[derive(Clone, Debug, PartialEq)]
pub struct MemoryThread {
    pub id: String,
    pub resource_id: String,
    pub title: String,
    pub metadata: Option<Value>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Clone, Copy, Debug)]
pub struct NewMemoryThread<'a> {
    pub id: &'a str,
    pub resource_id: &'a str,
    pub title: &'a str,
    pub metadata: Option<&'a Value>,
    pub created_at: &'a str,
    pub updated_at: &'a str,
}

#[derive(Debug, Error)]
pub enum MemoryThreadError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Fence(#[from] WorkflowWriteFenceError),
    #[error(
        "Thread {thread_id} already exists and belongs to a different resource. Use updateThreadResourceId to move a thread and its messages to another resource."
    )]
    ResourceMismatch { thread_id: String },
    #[error("Access denied: thread belongs to a different resource")]
    ResourceDenied,
    #[error("Stored Responses lineage prevents this message mutation")]
    ResponsesLineage,
    #[error("Thread {thread_id} not found")]
    NotFound { thread_id: String },
    #[error("{0}")]
    InvalidArgument(String),
    #[error("collation unavailable: {0}")]
    Collation(String),
}

pub async fn save_thread(
    pool: &PgPool,
    thread: NewMemoryThread<'_>,
    fence: Option<RunWriteFence<'_>>,
) -> Result<MemoryThread, MemoryThreadError> {
    let mut tx = pool.begin().await?;
    if let Some(fence) = fence {
        assert_claim_fence(&mut tx, FENCES, fence, "saveThread").await?;
    }
    let sql = format!(
        r#"INSERT INTO {THREADS} (id, "resourceId", title, metadata,
               "createdAt", "createdAtZ", "updatedAt", "updatedAtZ")
           VALUES ($1, $2, $3, $4,
               ($5::timestamptz AT TIME ZONE 'UTC'), $5::timestamptz,
               ($6::timestamptz AT TIME ZONE 'UTC'), $6::timestamptz)
           ON CONFLICT (id) DO UPDATE SET
               title = EXCLUDED.title,
               metadata = EXCLUDED.metadata,
               "updatedAt" = EXCLUDED."updatedAt",
               "updatedAtZ" = EXCLUDED."updatedAtZ"
           WHERE {THREADS}."resourceId" = EXCLUDED."resourceId"
           RETURNING {THREAD_COLUMNS}"#
    );
    let row = sqlx::query(&sql)
        .bind(thread.id)
        .bind(thread.resource_id)
        .bind(thread.title)
        .bind(thread.metadata.cloned())
        .bind(thread.created_at)
        .bind(thread.updated_at)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| MemoryThreadError::ResourceMismatch {
            thread_id: thread.id.to_owned(),
        })?;
    let saved = thread_from_row(&row)?;
    tx.commit().await?;
    Ok(saved)
}

pub async fn save_thread_for_project(
    pool: &PgPool,
    thread: NewMemoryThread<'_>,
    project_id: uuid::Uuid,
) -> Result<MemoryThread, MemoryThreadError> {
    let mut tx = pool.begin().await?;
    let sql = format!(
        r#"INSERT INTO {THREADS} (id, "resourceId", project_id, title, metadata,
               "createdAt", "createdAtZ", "updatedAt", "updatedAtZ")
           VALUES ($1, $2, $3, $4, $5,
               ($6::timestamptz AT TIME ZONE 'UTC'), $6::timestamptz,
               ($7::timestamptz AT TIME ZONE 'UTC'), $7::timestamptz)
           ON CONFLICT (id) DO UPDATE SET
               title = EXCLUDED.title,
               metadata = EXCLUDED.metadata,
               "updatedAt" = EXCLUDED."updatedAt",
               "updatedAtZ" = EXCLUDED."updatedAtZ"
           WHERE {THREADS}."resourceId" = EXCLUDED."resourceId"
               AND {THREADS}.project_id = EXCLUDED.project_id
           RETURNING {THREAD_COLUMNS}"#
    );
    let row = sqlx::query(&sql)
        .bind(thread.id)
        .bind(thread.resource_id)
        .bind(project_id)
        .bind(thread.title)
        .bind(thread.metadata.cloned())
        .bind(thread.created_at)
        .bind(thread.updated_at)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| MemoryThreadError::ResourceMismatch {
            thread_id: thread.id.to_owned(),
        })?;
    let saved = thread_from_row(&row)?;
    tx.commit().await?;
    Ok(saved)
}

pub async fn get_thread_for_project(
    pool: &PgPool,
    thread_id: &str,
    project_id: uuid::Uuid,
) -> Result<Option<MemoryThread>, MemoryThreadError> {
    let sql = format!("SELECT {THREAD_COLUMNS} FROM {THREADS} WHERE id = $1 AND project_id = $2");
    let row = sqlx::query(&sql)
        .bind(thread_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await?;
    row.as_ref().map(thread_from_row).transpose()
}

pub async fn thread_exists(pool: &PgPool, thread_id: &str) -> Result<bool, MemoryThreadError> {
    Ok(sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM public.scarlett_threads WHERE id = $1)",
    )
    .bind(thread_id)
    .fetch_one(pool)
    .await?)
}

pub async fn get_thread_by_id(
    pool: &PgPool,
    thread_id: &str,
    resource_id: Option<&str>,
) -> Result<Option<MemoryThread>, MemoryThreadError> {
    let sql = format!(
        "SELECT {THREAD_COLUMNS} FROM {THREADS} WHERE id = $1 AND ($2::text IS NULL OR \"resourceId\" = $2)"
    );
    let row = sqlx::query(&sql)
        .bind(thread_id)
        .bind(resource_id)
        .fetch_optional(pool)
        .await?;
    row.as_ref().map(thread_from_row).transpose()
}

pub async fn update_thread(
    pool: &PgPool,
    thread_id: &str,
    title: Option<&str>,
    metadata_patch: Option<&Value>,
    fence: Option<RunWriteFence<'_>>,
) -> Result<MemoryThread, MemoryThreadError> {
    let mut tx = pool.begin().await?;
    if let Some(fence) = fence {
        assert_claim_fence(&mut tx, FENCES, fence, "updateThread").await?;
    }
    let updated = match metadata_patch {
        None => write_thread(&mut tx, thread_id, title, None).await?,
        Some(patch) => {
            let existing = lock_thread(&mut tx, thread_id).await?;
            let merged = merge_metadata(existing.metadata.as_ref(), patch);
            write_thread(&mut tx, thread_id, title, Some(&merged)).await?
        }
    };
    tx.commit().await?;
    Ok(updated)
}

async fn write_thread(
    tx: &mut Transaction<'_, Postgres>,
    thread_id: &str,
    title: Option<&str>,
    metadata: Option<&Value>,
) -> Result<MemoryThread, MemoryThreadError> {
    let sql = format!(
        r#"UPDATE {THREADS} SET
               title = COALESCE($2, title),
               metadata = CASE WHEN $3::boolean THEN $4::jsonb ELSE metadata END,
               "updatedAt" = (now() AT TIME ZONE 'UTC'),
               "updatedAtZ" = now()
           WHERE id = $1
           RETURNING {THREAD_COLUMNS}"#
    );
    let row = sqlx::query(&sql)
        .bind(thread_id)
        .bind(title)
        .bind(metadata.is_some())
        .bind(metadata.cloned())
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| not_found(thread_id))?;
    thread_from_row(&row)
}

async fn lock_thread(
    tx: &mut Transaction<'_, Postgres>,
    thread_id: &str,
) -> Result<MemoryThread, MemoryThreadError> {
    let sql = format!("SELECT {THREAD_COLUMNS} FROM {THREADS} WHERE id = $1 FOR UPDATE");
    let row = sqlx::query(&sql)
        .bind(thread_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| not_found(thread_id))?;
    thread_from_row(&row)
}

fn merge_metadata(existing: Option<&Value>, patch: &Value) -> Value {
    let mut merged = match existing {
        Some(Value::Object(map)) => map.clone(),
        _ => Map::new(),
    };
    if let Value::Object(patch) = patch {
        merged.extend(patch.iter().map(|(k, v)| (k.clone(), v.clone())));
    }
    Value::Object(merged)
}

pub async fn delete_thread(pool: &PgPool, thread_id: &str) -> Result<(), MemoryThreadError> {
    let mut tx = pool.begin().await?;
    let lock = format!("SELECT id FROM {THREADS} WHERE id = $1 FOR UPDATE");
    sqlx::query(&lock)
        .bind(thread_id)
        .fetch_optional(&mut *tx)
        .await?;
    sweep_thread(&mut tx, thread_id).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn delete_thread_for_project(
    pool: &PgPool,
    thread_id: &str,
    resource_id: Option<&str>,
    project_id: uuid::Uuid,
) -> Result<bool, MemoryThreadError> {
    let mut tx = pool
        .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
        .await?;
    let sql = format!(
        r#"SELECT "resourceId" FROM {THREADS} WHERE id = $1 AND project_id = $2 FOR UPDATE"#
    );
    let locked = sqlx::query_scalar::<_, Option<String>>(&sql)
        .bind(thread_id)
        .bind(project_id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(owner) = locked else {
        tx.rollback().await?;
        return Ok(false);
    };
    if let (Some(caller), Some(owner)) = (resource_id, owner.as_deref())
        && !owner.is_empty()
        && caller != owner
    {
        tx.rollback().await?;
        return Err(MemoryThreadError::ResourceDenied);
    }
    sweep_thread(&mut tx, thread_id).await?;
    tx.commit().await?;
    Ok(true)
}

async fn sweep_thread(
    tx: &mut Transaction<'_, Postgres>,
    thread_id: &str,
) -> Result<(), MemoryThreadError> {
    let sql = format!("DELETE FROM {THREADS} WHERE id = $1");
    sqlx::query(&sql).bind(thread_id).execute(&mut **tx).await?;
    let sql = format!("DELETE FROM {MESSAGES} WHERE thread_id = $1");
    sqlx::query(&sql).bind(thread_id).execute(&mut **tx).await?;
    sqlx::query("DELETE FROM public.scarlett_thread_state WHERE \"threadId\" = $1")
        .bind(thread_id)
        .execute(&mut **tx)
        .await?;
    for table in vector_tables(tx).await? {
        let sql = format!(
            "DELETE FROM public.{} WHERE metadata->>'thread_id' = $1",
            quote_ident(&table)
        );
        sqlx::query(&sql).bind(thread_id).execute(&mut **tx).await?;
    }
    Ok(())
}

pub async fn delete_thread_locked(
    pool: &PgPool,
    thread_id: &str,
    resource_id: Option<&str>,
) -> Result<bool, MemoryThreadError> {
    let mut tx = pool
        .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
        .await?;
    let sql = format!(r#"SELECT "resourceId" FROM {THREADS} WHERE id = $1 FOR UPDATE"#);
    let locked = sqlx::query_scalar::<_, Option<String>>(&sql)
        .bind(thread_id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some(owner) = locked else {
        tx.rollback().await?;
        return Ok(false);
    };
    if let (Some(caller), Some(owner)) = (resource_id, owner.as_deref())
        && !owner.is_empty()
        && caller != owner
    {
        tx.rollback().await?;
        return Err(MemoryThreadError::ResourceDenied);
    }
    sweep_thread(&mut tx, thread_id).await?;
    tx.commit().await?;
    Ok(true)
}

async fn vector_tables(tx: &mut Transaction<'_, Postgres>) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT tablename::text FROM pg_tables WHERE schemaname = 'public' \
         AND (tablename = 'memory_messages' OR tablename LIKE 'memory_messages_%')",
    )
    .fetch_all(&mut **tx)
    .await
}

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

pub(crate) fn not_found(thread_id: &str) -> MemoryThreadError {
    MemoryThreadError::NotFound {
        thread_id: thread_id.to_owned(),
    }
}

pub(crate) fn thread_from_row(row: &PgRow) -> Result<MemoryThread, MemoryThreadError> {
    Ok(MemoryThread {
        id: row.try_get("id")?,
        resource_id: row.try_get("resourceId")?,
        title: row.try_get("title")?,
        metadata: row.try_get("metadata")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}
