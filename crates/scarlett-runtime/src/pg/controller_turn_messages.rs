use std::collections::HashSet;

use chrono::DateTime;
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
    #[error("Scoped turn message id {message_id} conflicts with an existing durable message")]
    IdConflict { message_id: String },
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
    let mut updateable_ids = HashSet::new();
    save_turn_messages_with_updates(pool, scope, messages, fence, &mut updateable_ids).await
}

pub(crate) async fn save_turn_messages_with_updates(
    pool: &PgPool,
    scope: TurnScope<'_>,
    messages: &[NewMessage<'_>],
    fence: Option<RunWriteFence<'_>>,
    updateable_ids: &mut HashSet<String>,
) -> Result<(), TurnStoreError> {
    if messages.is_empty() {
        return Ok(());
    }
    let (tx, inserted_ids) =
        stage_turn_messages(pool, scope, messages, fence, updateable_ids).await?;
    tx.commit().await?;
    updateable_ids.extend(inserted_ids);
    Ok(())
}

pub(crate) async fn stage_turn_messages(
    pool: &PgPool,
    scope: TurnScope<'_>,
    messages: &[NewMessage<'_>],
    fence: Option<RunWriteFence<'_>>,
    updateable_ids: &HashSet<String>,
) -> Result<(Transaction<'static, Postgres>, Vec<String>), TurnStoreError> {
    check_scopes(scope, messages)?;
    let ordered = unique_messages(messages)?;
    let mut tx = pool.begin().await?;
    if let Some(fence) = fence {
        assert_claim_fence(&mut tx, FENCES, fence, "saveTurnMessages")
            .await
            .map_err(|error| TurnStoreError::Thread(error.into()))?;
    }
    lock_scope_thread(&mut tx, scope).await?;
    let mut inserted_ids = Vec::new();
    for message in ordered {
        if upsert_scoped_message(&mut tx, scope, message, updateable_ids.contains(message.id))
            .await?
        {
            inserted_ids.push(message.id.to_owned());
        }
    }
    bump_threads(&mut tx, &[scope.thread_id.to_owned()]).await?;
    Ok((tx, inserted_ids))
}

pub async fn load_turn_messages(
    pool: &PgPool,
    scope: TurnScope<'_>,
) -> Result<Vec<MemoryMessage>, MemoryThreadError> {
    load_recent_turn_messages(pool, scope, None).await
}

/// The newest messages of the thread, oldest first, at most `limit`. Past the limit the oldest
/// message kept moves in steps of an eighth of it, not one message a turn, so the prompt built
/// from these rows keeps the same start and stays in the provider's cache.
pub async fn load_recent_turn_messages(
    pool: &PgPool,
    scope: TurnScope<'_>,
    limit: Option<i64>,
) -> Result<Vec<MemoryMessage>, MemoryThreadError> {
    let scoped = format!(
        r#"FROM {MESSAGES}
           WHERE {MESSAGES}.thread_id = $1
               AND {MESSAGES}."resourceId" IS NOT DISTINCT FROM $2
               AND EXISTS (
                   SELECT 1 FROM {THREADS} scoped_thread
                   WHERE scoped_thread.id = $1
                       AND scoped_thread."resourceId" = $2
               )"#
    );
    let sql = format!(
        r#"SELECT {MESSAGE_COLUMNS} {scoped}
           ORDER BY {RAW_CREATED_AT} DESC, id DESC
           LIMIT CASE WHEN $3::bigint IS NULL THEN NULL ELSE (
               SELECT total - GREATEST(0, (total - $3 + $4 - 1) / $4 * $4)
               FROM (SELECT COUNT(*) AS total {scoped}) counted
           ) END"#
    );
    let rows = sqlx::query(&sql)
        .bind(scope.thread_id)
        .bind(scope.resource_id)
        .bind(limit)
        .bind(match limit {
            Some(limit) => (limit / 8).max(1),
            None => 1,
        })
        .fetch_all(pool)
        .await?;
    rows.iter().rev().map(message_from_row).collect()
}

fn unique_messages<'batch, 'data>(
    messages: &'batch [NewMessage<'data>],
) -> Result<Vec<&'batch NewMessage<'data>>, TurnStoreError> {
    let mut ordered: Vec<_> = messages.iter().collect();
    ordered.sort_by(|left, right| left.id.cmp(right.id));
    let mut unique: Vec<&NewMessage<'data>> = Vec::with_capacity(ordered.len());
    for message in ordered {
        if let Some(previous) = unique.last().filter(|previous| previous.id == message.id) {
            if same_durable_message(previous, message) {
                continue;
            }
            return Err(TurnStoreError::DuplicateMessageId {
                message_id: message.id.to_owned(),
            });
        }
        unique.push(message);
    }
    Ok(unique)
}

fn message_type<'a>(message: &'a NewMessage<'_>) -> &'a str {
    match message.msg_type {
        Some(msg_type) => msg_type,
        None => "v2",
    }
}

fn same_durable_message(left: &NewMessage<'_>, right: &NewMessage<'_>) -> bool {
    left.id == right.id
        && left.thread_id == right.thread_id
        && left.resource_id == right.resource_id
        && left.role == right.role
        && message_type(left) == message_type(right)
        && left.content == right.content
        && same_created_at(left.created_at, right.created_at)
}

fn same_created_at(left: &str, right: &str) -> bool {
    match (
        DateTime::parse_from_rfc3339(left),
        DateTime::parse_from_rfc3339(right),
    ) {
        (Ok(left), Ok(right)) => left == right,
        _ => left == right,
    }
}

fn check_scopes(scope: TurnScope<'_>, messages: &[NewMessage<'_>]) -> Result<(), TurnStoreError> {
    for message in messages {
        if message.thread_id != Some(scope.thread_id)
            || message.resource_id != Some(scope.resource_id)
        {
            let thread_id = match message.thread_id {
                Some(thread_id) => thread_id,
                None => "",
            };
            let resource_id = match message.resource_id {
                Some(resource_id) => resource_id,
                None => "",
            };
            return Err(TurnStoreError::InputScopeMismatch {
                message_id: message.id.to_owned(),
                thread_id: thread_id.to_owned(),
                resource_id: resource_id.to_owned(),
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

type ExistingMessage = (String, Option<String>, String, String, bool, String);

async fn insert_scoped_message(
    tx: &mut Transaction<'_, Postgres>,
    scope: TurnScope<'_>,
    message: &NewMessage<'_>,
    content: &str,
) -> Result<bool, TurnStoreError> {
    let sql = format!(
        r#"INSERT INTO {MESSAGES}
               (id, thread_id, content, role, type, "resourceId", "createdAt", "createdAtZ")
           VALUES ($1, $2, $3, $4, $5, $6, ($7::timestamptz AT TIME ZONE 'UTC'), $7::timestamptz)
           ON CONFLICT (id) DO NOTHING
           RETURNING id"#
    );
    let inserted = sqlx::query(&sql)
        .bind(message.id)
        .bind(scope.thread_id)
        .bind(content)
        .bind(message.role)
        .bind(message_type(message))
        .bind(scope.resource_id)
        .bind(message.created_at)
        .fetch_optional(&mut **tx)
        .await?;
    Ok(inserted.is_some())
}

async fn lock_existing_message(
    tx: &mut Transaction<'_, Postgres>,
    message: &NewMessage<'_>,
) -> Result<Option<ExistingMessage>, TurnStoreError> {
    let existing = sqlx::query_as::<_, ExistingMessage>(&format!(
        r#"SELECT thread_id, "resourceId", role, type,
                  "createdAt" = ($2::timestamptz AT TIME ZONE 'UTC'), content
           FROM {MESSAGES} WHERE id = $1 FOR UPDATE"#
    ))
    .bind(message.id)
    .bind(message.created_at)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(existing)
}

fn check_existing_message(
    scope: TurnScope<'_>,
    message: &NewMessage<'_>,
    existing: &ExistingMessage,
) -> Result<(), TurnStoreError> {
    let (thread_id, resource_id, role, msg_type, same_created_at, _) = existing;
    if *thread_id != scope.thread_id || resource_id.as_deref() != Some(scope.resource_id) {
        return Err(TurnStoreError::IdOwnedElsewhere {
            message_id: message.id.to_owned(),
        });
    }
    if *role != message.role || *msg_type != message_type(message) || !same_created_at {
        return Err(TurnStoreError::IdConflict {
            message_id: message.id.to_owned(),
        });
    }
    Ok(())
}

async fn replace_message_content(
    tx: &mut Transaction<'_, Postgres>,
    message: &NewMessage<'_>,
    content: &str,
) -> Result<(), TurnStoreError> {
    sqlx::query(&format!("UPDATE {MESSAGES} SET content = $2 WHERE id = $1"))
        .bind(message.id)
        .bind(content)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

async fn upsert_scoped_message(
    tx: &mut Transaction<'_, Postgres>,
    scope: TurnScope<'_>,
    message: &NewMessage<'_>,
    allow_content_update: bool,
) -> Result<bool, TurnStoreError> {
    let content_value = JsValue::from(message.content);
    let content = content_text(&content_value);
    if insert_scoped_message(tx, scope, message, &content).await? {
        return Ok(true);
    }
    let Some(existing) = lock_existing_message(tx, message).await? else {
        return Err(TurnStoreError::IdConflict {
            message_id: message.id.to_owned(),
        });
    };
    check_existing_message(scope, message, &existing)?;
    let existing_content = &existing.5;
    let content_matches = serde_json::from_str::<serde_json::Value>(existing_content)
        .is_ok_and(|existing| existing == *message.content);
    if !content_matches {
        if !allow_content_update || message.role != "assistant" {
            return Err(TurnStoreError::IdConflict {
                message_id: message.id.to_owned(),
            });
        }
        replace_message_content(tx, message, &content).await?;
    }
    Ok(false)
}
