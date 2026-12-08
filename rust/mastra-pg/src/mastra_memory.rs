//! Mastra memory threads and messages (`mastra_threads`, `mastra_messages`).
//!
//! Thread upsert and every read are scoped by `resourceId`, matching the shipped
//! `@mastra/pg` thread storage (`dist/index.js:13968-14035`).
//!
//! Message save is the one deliberately unscoped write. It matches the shipped
//! `saveMessages` (`dist/index.js:14705-14770`): `ON CONFLICT (id)` rewrites `thread_id`,
//! `content`, `role`, `type` and `resourceId` of an existing row with the same id, while
//! `createdAt` is left alone. Callers must mint a fresh id per message; reusing an id
//! that belongs to another thread moves that row.

use serde_json::Value;
use sqlx::PgPool;

/// Failure of a memory storage operation.
#[derive(Debug, thiserror::Error)]
pub enum MemoryError {
    /// A message named a thread id that does not exist (any resource).
    #[error("Thread {0} not found")]
    ThreadNotFound(String),
    /// The underlying query or transaction failed.
    #[error("memory storage query failed: {0}")]
    Database(#[from] sqlx::Error),
}

/// Parameters for [`create_thread`].
#[derive(Clone, Copy, Debug)]
pub struct NewThread<'a> {
    pub id: &'a str,
    pub resource_id: &'a str,
    pub title: &'a str,
    pub metadata: &'a Value,
}

/// A message to persist with [`save_messages`]. `content` is the already-serialized
/// text stored in the `content` column. `created_at` is an ISO-8601 timestamp, or
/// `None` for the database clock.
#[derive(Clone, Copy, Debug)]
pub struct NewMessage<'a> {
    pub id: &'a str,
    pub thread_id: &'a str,
    pub resource_id: &'a str,
    pub role: &'a str,
    pub content: &'a str,
    pub created_at: Option<&'a str>,
}

/// Direction of the `createdAt, id` ordering used by [`list_messages`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    Asc,
    Desc,
}

impl Order {
    const fn sql(self) -> &'static str {
        match self {
            Self::Asc => "ASC",
            Self::Desc => "DESC",
        }
    }
}

/// Upserts a thread. An existing thread with the same id is updated only when it
/// belongs to `new.resource_id` (`dist/index.js:13968-14035`). Returns the thread JSON,
/// or `None` when the id is owned by another resource.
pub async fn create_thread(pool: &PgPool, new: NewThread<'_>) -> Result<Option<Value>, MemoryError> {
    sqlx::query_scalar::<_, Value>(
        r#"INSERT INTO mastra_threads (id, "resourceId", title, metadata, "createdAt", "createdAtZ", "updatedAt", "updatedAtZ")
           VALUES ($1,$2,$3,$4,NOW(),NOW(),NOW(),NOW())
           ON CONFLICT (id) DO UPDATE SET title=EXCLUDED.title, metadata=EXCLUDED.metadata, "updatedAt"=NOW(), "updatedAtZ"=NOW()
           WHERE mastra_threads."resourceId"=EXCLUDED."resourceId"
           RETURNING jsonb_build_object('id',id,'resourceId',"resourceId",'title',title,'metadata',metadata,'createdAt',to_char("createdAtZ" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),'updatedAt',to_char("updatedAtZ" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'))"#,
    )
    .bind(new.id)
    .bind(new.resource_id)
    .bind(new.title)
    .bind(new.metadata)
    .fetch_optional(pool)
    .await
    .map_err(Into::into)
}

/// Reads a thread owned by `resource_id` as thread JSON.
pub async fn get_thread(
    pool: &PgPool,
    thread_id: &str,
    resource_id: &str,
) -> Result<Option<Value>, MemoryError> {
    sqlx::query_scalar::<_, Value>(
        r#"SELECT jsonb_build_object('id',id,'resourceId',"resourceId",'title',title,'metadata',metadata,'createdAt',to_char("createdAtZ" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),'updatedAt',to_char("updatedAtZ" AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'))
           FROM mastra_threads WHERE id = $1 AND "resourceId" = $2"#,
    )
    .bind(thread_id)
    .bind(resource_id)
    .fetch_optional(pool)
    .await
    .map_err(Into::into)
}

/// Whether a thread with `thread_id` exists for `resource_id`.
pub async fn thread_exists(pool: &PgPool, thread_id: &str, resource_id: &str) -> Result<bool, MemoryError> {
    sqlx::query_scalar::<_, bool>(
        r#"SELECT EXISTS(SELECT 1 FROM mastra_threads WHERE id = $1 AND "resourceId" = $2)"#,
    )
    .bind(thread_id)
    .bind(resource_id)
    .fetch_one(pool)
    .await
    .map_err(Into::into)
}

/// Saves messages in one transaction, following the shipped unscoped `ON CONFLICT (id)`
/// rewrite (`dist/index.js:14705-14770`; see the module docs). Every referenced thread
/// must exist, checked by id alone as upstream does. Each touched thread's `updatedAt`
/// is bumped to the save time.
pub async fn save_messages(pool: &PgPool, messages: &[NewMessage<'_>]) -> Result<(), MemoryError> {
    if messages.is_empty() {
        return Ok(());
    }
    let mut threads: Vec<&str> = Vec::new();
    for message in messages {
        if !threads.contains(&message.thread_id) {
            threads.push(message.thread_id);
        }
    }
    for thread_id in &threads {
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM mastra_threads WHERE id = $1)")
                .bind(thread_id)
                .fetch_one(pool)
                .await?;
        if !exists {
            return Err(MemoryError::ThreadNotFound((*thread_id).to_owned()));
        }
    }
    let mut tx = pool.begin().await?;
    for message in messages {
        sqlx::query(
            r#"INSERT INTO mastra_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId")
               VALUES ($1,$2,$3,$4,'v2',COALESCE($5::timestamptz,NOW()),COALESCE($5::timestamptz,NOW()),$6)
               ON CONFLICT (id) DO UPDATE SET thread_id=EXCLUDED.thread_id,content=EXCLUDED.content,role=EXCLUDED.role,type=EXCLUDED.type,"resourceId"=EXCLUDED."resourceId""#,
        )
        .bind(message.id)
        .bind(message.thread_id)
        .bind(message.content)
        .bind(message.role)
        .bind(message.created_at)
        .bind(message.resource_id)
        .execute(&mut *tx)
        .await?;
    }
    for thread_id in &threads {
        sqlx::query(r#"UPDATE mastra_threads SET "updatedAt"=NOW(),"updatedAtZ"=NOW() WHERE id=$1"#)
            .bind(thread_id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Counts the messages of a thread owned by `resource_id`.
pub async fn count_messages(pool: &PgPool, thread_id: &str, resource_id: &str) -> Result<i64, MemoryError> {
    sqlx::query_scalar::<_, i64>(
        r#"SELECT COUNT(*) FROM mastra_messages WHERE thread_id = $1 AND "resourceId" = $2"#,
    )
    .bind(thread_id)
    .bind(resource_id)
    .fetch_one(pool)
    .await
    .map_err(Into::into)
}

/// Lists one page of messages of a thread owned by `resource_id` as message JSON,
/// ordered by `createdAt` then `id` in `order`. `type` is included only when it is not
/// the default `v2`.
pub async fn list_messages(
    pool: &PgPool,
    thread_id: &str,
    resource_id: &str,
    offset: i64,
    limit: i64,
    order: Order,
) -> Result<Vec<Value>, MemoryError> {
    let direction = order.sql();
    let statement = format!(
        r#"SELECT jsonb_build_object('id', id, 'content', content::jsonb, 'role', role, 'createdAt', to_char(COALESCE("createdAtZ", "createdAt") AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'), 'threadId', thread_id, 'resourceId', "resourceId") || CASE WHEN type IS NOT NULL AND type <> 'v2' THEN jsonb_build_object('type', type) ELSE '{{}}'::jsonb END FROM mastra_messages WHERE thread_id = $1 AND "resourceId" = $2 ORDER BY "createdAt" {direction}, id {direction} LIMIT $3 OFFSET $4"#
    );
    sqlx::query_scalar::<_, Value>(&statement)
        .bind(thread_id)
        .bind(resource_id)
        .bind(limit)
        .bind(offset)
        .fetch_all(pool)
        .await
        .map_err(Into::into)
}
