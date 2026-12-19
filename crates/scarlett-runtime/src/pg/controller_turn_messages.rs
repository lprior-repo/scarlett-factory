use sqlx::{PgPool, Postgres, Transaction};
use thiserror::Error;

use crate::pg::js_value::JsValue;
use crate::pg::memory_message_save::NewMessage;
use crate::pg::memory_messages::{
    MESSAGE_COLUMNS, MemoryMessage, RAW_CREATED_AT, bump_threads, content_text, message_from_row,
};
use crate::pg::memory_threads::{FENCES, MESSAGES, MemoryThreadError, THREADS, not_found};
use crate::pg::workflow_write_fence::{RunWriteFence, assert_claim_fence};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TurnScope<'a> {
    pub thread_id: &'a str,
    pub resource_id: &'a str,
}

#[derive(Debug, Error)]
pub enum TurnStoreError {
    #[error(transparent)]
    Thread(#[from] MemoryThreadError),
    #[error(
        "Scoped turn message {message_id} declares thread {thread_id} resource {resource_id}, outside the turn scope"
    )]
    InputScopeMismatch {
        message_id: String,
        thread_id: String,
        resource_id: String,
    },
    #[error("Scoped turn message id {message_id} is owned by another thread/resource scope")]
    IdOwnedElsewhere { message_id: String },
    #[error("Scoped turn batch contains duplicate message id {message_id}")]
    DuplicateMessageId { message_id: String },
}

impl From<sqlx::Error> for TurnStoreError {
    fn from(error: sqlx::Error) -> Self {
        Self::Thread(MemoryThreadError::Database(error))
    }
}

pub async fn save_turn_messages(
    pool: &PgPool,
    scope: TurnScope<'_>,
    messages: &[NewMessage<'_>],
    fence: Option<RunWriteFence<'_>>,
) -> Result<(), TurnStoreError> {
    if messages.is_empty() {
        return Ok(());
    }
    check_scopes(scope, messages)?;
    let mut ordered: Vec<_> = messages.iter().collect();
    ordered.sort_by(|left, right| left.id.cmp(right.id));
    if let Some(duplicate) = ordered.windows(2).find(|pair| pair[0].id == pair[1].id) {
        return Err(TurnStoreError::DuplicateMessageId {
            message_id: duplicate[0].id.to_owned(),
        });
    }
    let mut tx = pool.begin().await?;
    if let Some(fence) = fence {
        assert_claim_fence(&mut tx, FENCES, fence, "saveTurnMessages")
            .await
            .map_err(|error| TurnStoreError::Thread(error.into()))?;
    }
    lock_scope_thread(&mut tx, scope).await?;
    for message in ordered {
        upsert_scoped_message(&mut tx, scope, message).await?;
    }
    bump_threads(&mut tx, &[scope.thread_id.to_owned()]).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn load_turn_messages(
    pool: &PgPool,
    scope: TurnScope<'_>,
) -> Result<Vec<MemoryMessage>, MemoryThreadError> {
    load_recent_turn_messages(pool, scope, None).await
}

pub async fn load_recent_turn_messages(
    pool: &PgPool,
    scope: TurnScope<'_>,
    limit: Option<i64>,
) -> Result<Vec<MemoryMessage>, MemoryThreadError> {
    let sql = format!(
        r#"SELECT {MESSAGE_COLUMNS} FROM {MESSAGES}
           WHERE {MESSAGES}.thread_id = $1
               AND {MESSAGES}."resourceId" IS NOT DISTINCT FROM $2
               AND EXISTS (
                   SELECT 1 FROM {THREADS} scoped_thread
                   WHERE scoped_thread.id = $1
                       AND scoped_thread."resourceId" = $2
               )
           ORDER BY {RAW_CREATED_AT} DESC, id DESC LIMIT $3"#
    );
    let rows = sqlx::query(&sql)
        .bind(scope.thread_id)
        .bind(scope.resource_id)
        .bind(limit)
        .fetch_all(pool)
        .await?;
    rows.iter().rev().map(message_from_row).collect()
}

fn check_scopes(scope: TurnScope<'_>, messages: &[NewMessage<'_>]) -> Result<(), TurnStoreError> {
    for message in messages {
        if message.thread_id != Some(scope.thread_id)
            || message.resource_id != Some(scope.resource_id)
        {
            return Err(TurnStoreError::InputScopeMismatch {
                message_id: message.id.to_owned(),
                thread_id: message.thread_id.unwrap_or_default().to_owned(),
                resource_id: message.resource_id.unwrap_or_default().to_owned(),
            });
        }
    }
    Ok(())
}

async fn lock_scope_thread(
    tx: &mut Transaction<'_, Postgres>,
    scope: TurnScope<'_>,
) -> Result<(), MemoryThreadError> {
    let sql = format!("SELECT \"resourceId\" FROM {THREADS} WHERE id = $1 FOR UPDATE");
    let resource_id = sqlx::query_scalar::<_, String>(&sql)
        .bind(scope.thread_id)
        .fetch_optional(&mut **tx)
        .await?;
    match resource_id {
        None => Err(not_found(scope.thread_id)),
        Some(resource_id) if resource_id != scope.resource_id => {
            Err(MemoryThreadError::ResourceMismatch {
                thread_id: scope.thread_id.to_owned(),
            })
        }
        Some(_) => Ok(()),
    }
}

async fn upsert_scoped_message(
    tx: &mut Transaction<'_, Postgres>,
    scope: TurnScope<'_>,
    message: &NewMessage<'_>,
) -> Result<(), TurnStoreError> {
    let sql = format!(
        r#"INSERT INTO {MESSAGES}
               (id, thread_id, content, role, type, "resourceId", "createdAt", "createdAtZ")
           VALUES ($1, $2, $3, $4, $5, $6, ($7::timestamptz AT TIME ZONE 'UTC'), $7::timestamptz)
           ON CONFLICT (id) DO UPDATE SET
               content = EXCLUDED.content,
               role = EXCLUDED.role,
               type = EXCLUDED.type
           WHERE {MESSAGES}.thread_id = EXCLUDED.thread_id
               AND {MESSAGES}."resourceId" IS NOT DISTINCT FROM EXCLUDED."resourceId"
           RETURNING id"#
    );
    let row = sqlx::query(&sql)
        .bind(message.id)
        .bind(scope.thread_id)
        .bind(content_text(&JsValue::from(message.content)))
        .bind(message.role)
        .bind(message.msg_type.unwrap_or("v2"))
        .bind(scope.resource_id)
        .bind(message.created_at)
        .fetch_optional(&mut **tx)
        .await?;
    if row.is_none() {
        return Err(TurnStoreError::IdOwnedElsewhere {
            message_id: message.id.to_owned(),
        });
    }
    Ok(())
}
