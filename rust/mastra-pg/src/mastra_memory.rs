//! Mastra memory threads and messages (`mastra_threads`, `mastra_messages`).
//!
//! Every read and write is scoped by resource. A message ID must not be used
//! to move an existing message to another thread or resource.

use serde_json::Value;
use sqlx::PgPool;

/// Failure of a memory storage operation.
#[derive(Debug, thiserror::Error)]
pub enum MemoryError {
    /// A message named a thread that does not exist for this resource.
    #[error("Thread {0} not found")]
    ThreadNotFound(String),
    /// The given message ID is already owned by another thread or resource.
    #[error("Message belongs to a different thread")]
    MessageScope,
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
pub async fn create_thread(
    pool: &PgPool,
    new: NewThread<'_>,
) -> Result<Option<Value>, MemoryError> {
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

/// Creates an empty thread if needed without overwriting existing thread metadata.
/// Returns false if another resource owns the ID.
pub async fn ensure_thread(
    pool: &PgPool,
    thread_id: &str,
    resource_id: &str,
) -> Result<bool, MemoryError> {
    let inserted = sqlx::query(
        r#"INSERT INTO mastra_threads (id, "resourceId", title, "createdAt", "createdAtZ", "updatedAt", "updatedAtZ")
           VALUES ($1,$2,'',NOW(),NOW(),NOW(),NOW()) ON CONFLICT (id) DO NOTHING"#,
    )
    .bind(thread_id)
    .bind(resource_id)
    .execute(pool)
    .await?
    .rows_affected();
    if inserted != 0 {
        return Ok(true);
    }
    thread_exists(pool, thread_id, resource_id).await
}

/// Reads a thread owned by `resource_id` as thread JSON.
pub async fn get_thread(
    pool: &PgPool,
    thread_id: &str,
    resource_id: &str,
) -> Result<Option<Value>, MemoryError> {
    sqlx::query_scalar::<_, Value>(
        r#"SELECT jsonb_build_object('id',id,'resourceId',"resourceId",'title',title,'metadata',metadata,'createdAt',to_char(COALESCE("createdAtZ", "createdAt") AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),'updatedAt',to_char(COALESCE("updatedAtZ", "updatedAt") AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'))
           FROM mastra_threads WHERE id = $1 AND "resourceId" = $2"#,
    )
    .bind(thread_id)
    .bind(resource_id)
    .fetch_optional(pool)
    .await
    .map_err(Into::into)
}

/// Whether a thread with `thread_id` exists for `resource_id`.
pub async fn thread_exists(
    pool: &PgPool,
    thread_id: &str,
    resource_id: &str,
) -> Result<bool, MemoryError> {
    sqlx::query_scalar::<_, bool>(
        r#"SELECT EXISTS(SELECT 1 FROM mastra_threads WHERE id = $1 AND "resourceId" = $2)"#,
    )
    .bind(thread_id)
    .bind(resource_id)
    .fetch_one(pool)
    .await
    .map_err(Into::into)
}

/// Saves the full batch in one transaction. Updating the scoped thread rows first
/// locks their ownership for the write; a conflict elsewhere rolls back the batch.
pub async fn save_messages(pool: &PgPool, messages: &[NewMessage<'_>]) -> Result<(), MemoryError> {
    if messages.is_empty() {
        return Ok(());
    }
    let mut threads: Vec<_> = messages
        .iter()
        .map(|message| (message.thread_id, message.resource_id))
        .collect();
    threads.sort_unstable();
    threads.dedup();
    let mut tx = pool.begin().await?;
    for (thread_id, resource_id) in threads {
        let updated = sqlx::query(
            r#"UPDATE mastra_threads SET "updatedAt"=NOW(),"updatedAtZ"=NOW() WHERE id=$1 AND "resourceId"=$2"#,
        )
        .bind(thread_id)
        .bind(resource_id)
        .execute(&mut *tx)
        .await?;
        if updated.rows_affected() == 0 {
            return Err(MemoryError::ThreadNotFound(thread_id.to_owned()));
        }
    }
    for message in messages {
        let saved = sqlx::query(
            r#"INSERT INTO mastra_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId")
               VALUES ($1,$2,$3,$4,'v2',COALESCE($5::timestamptz,NOW()),COALESCE($5::timestamptz,NOW()),$6)
               ON CONFLICT (id) DO UPDATE SET content=EXCLUDED.content,role=EXCLUDED.role,type=EXCLUDED.type
               WHERE mastra_messages.thread_id=EXCLUDED.thread_id AND mastra_messages."resourceId"=EXCLUDED."resourceId""#,
        )
        .bind(message.id)
        .bind(message.thread_id)
        .bind(message.content)
        .bind(message.role)
        .bind(message.created_at)
        .bind(message.resource_id)
        .execute(&mut *tx)
        .await?;
        if saved.rows_affected() == 0 {
            return Err(MemoryError::MessageScope);
        }
    }
    tx.commit().await?;
    Ok(())
}

/// Counts the messages of a thread owned by `resource_id`.
pub async fn count_messages(
    pool: &PgPool,
    thread_id: &str,
    resource_id: &str,
) -> Result<i64, MemoryError> {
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
    list_rows(pool, thread_id, Some(resource_id), offset, limit, order).await
}

/// Lists one page of a thread's messages regardless of `resourceId`, with the same projection
/// and ordering as [`list_messages`]. Callers must have validated the thread's owner first.
pub async fn list_thread_messages(
    pool: &PgPool,
    thread_id: &str,
    offset: i64,
    limit: i64,
    order: Order,
) -> Result<Vec<Value>, MemoryError> {
    list_rows(pool, thread_id, None, offset, limit, order).await
}

async fn list_rows(
    pool: &PgPool,
    thread_id: &str,
    resource_id: Option<&str>,
    offset: i64,
    limit: i64,
    order: Order,
) -> Result<Vec<Value>, MemoryError> {
    let direction = order.sql();
    // Keep the original content's property order for serialized part fingerprints.
    let projection = r#"SELECT json_build_object('id', id, 'content', content::json, 'role', role, 'createdAt', to_char(COALESCE("createdAtZ", "createdAt") AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'), 'threadId', thread_id, 'resourceId', "resourceId", 'type', type) FROM mastra_messages"#;
    let statement = match resource_id {
        Some(_) => format!(
            r#"{projection} WHERE thread_id = $1 AND "resourceId" = $2 ORDER BY "createdAt" {direction}, id {direction} LIMIT $3 OFFSET $4"#
        ),
        None => format!(
            r#"{projection} WHERE thread_id = $1 ORDER BY "createdAt" {direction}, id {direction} LIMIT $2 OFFSET $3"#
        ),
    };
    let query = sqlx::query_scalar::<_, Value>(&statement).bind(thread_id);
    let query = match resource_id {
        Some(resource_id) => query.bind(resource_id),
        None => query,
    };
    let mut messages = query.bind(limit).bind(offset).fetch_all(pool).await?;
    for message in &mut messages {
        if matches!(message["type"].as_str(), None | Some("v2"))
            && let Some(message) = message.as_object_mut()
        {
            message.shift_remove("type");
        }
    }
    Ok(messages)
}
