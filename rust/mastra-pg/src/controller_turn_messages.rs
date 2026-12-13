use sqlx::{PgPool, Postgres, Transaction};
use thiserror::Error;

use crate::js_value::JsValue;
use crate::memory_message_save::NewMessage;
use crate::memory_messages::{
    MESSAGE_COLUMNS, MemoryMessage, RAW_CREATED_AT, bump_threads, content_text, message_from_row,
};
use crate::memory_threads::{
    FENCES, MESSAGES, MemoryThreadError, THREAD_COLUMNS, THREADS, not_found, thread_from_row,
};
use crate::workflow_write_fence::{RunWriteFence, assert_claim_fence};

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
    for message in ordered {
        upsert_scoped_message(&mut tx, scope, message).await?;
    }
    lock_scope_thread(&mut tx, scope).await?;
    bump_threads(&mut tx, &[scope.thread_id.to_owned()]).await?;
    tx.commit().await?;
    Ok(())
}

pub async fn load_turn_messages(
    pool: &PgPool,
    scope: TurnScope<'_>,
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
           ORDER BY {RAW_CREATED_AT} ASC, id ASC"#
    );
    let rows = sqlx::query(&sql)
        .bind(scope.thread_id)
        .bind(scope.resource_id)
        .fetch_all(pool)
        .await?;
    rows.iter().map(message_from_row).collect()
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
    let sql = format!("SELECT {THREAD_COLUMNS} FROM {THREADS} WHERE id = $1 FOR UPDATE");
    let row = sqlx::query(&sql)
        .bind(scope.thread_id)
        .fetch_optional(&mut **tx)
        .await?;
    let thread = row
        .as_ref()
        .map(thread_from_row)
        .transpose()?
        .ok_or_else(|| not_found(scope.thread_id))?;
    if thread.resource_id != scope.resource_id {
        return Err(MemoryThreadError::ResourceMismatch {
            thread_id: thread.id.clone(),
        });
    }
    Ok(())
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
