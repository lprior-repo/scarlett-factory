//! Message save: validates inputs, upserts each message in one fenced transaction and echoes
//! the saved set (last write wins per id, ordered by createdAt).

use serde_json::Value;
use sqlx::{PgPool, Postgres, Transaction};

use crate::js_value::JsValue;

use crate::memory_messages::{
    assert_thread_exists, bump_threads, content_text, content_value, distinct_threads,
};
use crate::memory_threads::{FENCES, MESSAGES, MemoryThreadError};
use crate::workflow_write_fence::{RunWriteFence, assert_claim_fence};

/// One message as the caller supplies it; `content` may be an object or its JSON text.
#[derive(Clone, Copy, Debug)]
pub struct NewMessage<'a> {
    pub id: &'a str,
    pub thread_id: Option<&'a str>,
    pub resource_id: Option<&'a str>,
    pub role: &'a str,
    pub content: &'a Value,
    pub created_at: &'a str,
    pub msg_type: Option<&'a str>,
}

/// Echo of a saved message; `msg_type` is present only when the input carried one.
#[derive(Clone, Debug, PartialEq)]
pub struct SavedMessage {
    pub id: String,
    pub thread_id: String,
    pub resource_id: String,
    pub role: String,
    pub created_at: String,
    pub content: JsValue,
    pub msg_type: Option<String>,
}

/// Upserts messages atomically; an empty batch returns without touching the database.
pub async fn save_messages(
    pool: &PgPool,
    messages: &[NewMessage<'_>],
    fence: Option<RunWriteFence<'_>>,
) -> Result<Vec<SavedMessage>, MemoryThreadError> {
    if messages.is_empty() {
        return Ok(Vec::new());
    }
    let owners = check_inputs(messages)?;
    let mut tx = pool.begin().await?;
    if let Some(fence) = fence {
        assert_claim_fence(&mut tx, FENCES, fence, "saveMessages").await?;
    }
    for (message, (thread_id, resource_id)) in messages.iter().zip(&owners) {
        assert_thread_exists(&mut tx, thread_id).await?;
        upsert_message(&mut tx, message, thread_id, resource_id).await?;
    }
    bump_threads(
        &mut tx,
        &distinct_threads(owners.iter().map(|(t, _)| (*t).to_owned()).collect()),
    )
    .await?;
    tx.commit().await?;
    echo_saved(messages, &owners)
}

/// Saves every message of `thread_id`/`resource_id` in one transaction and returns the echo.
/// The thread row is locked first, so a thread moved to another resource after the lock is
/// taken cannot receive writes; a message id already stored for any other thread or resource
/// is left untouched and fails the whole batch.
pub(crate) async fn save_owned_messages(
    pool: &PgPool,
    thread_id: &str,
    resource_id: &str,
    messages: &[NewMessage<'_>],
    fence: Option<RunWriteFence<'_>>,
) -> Result<Vec<SavedMessage>, MemoryThreadError> {
    let owners = check_inputs(messages)?;
    let mut tx = pool.begin().await?;
    if let Some(fence) = fence {
        assert_claim_fence(&mut tx, FENCES, fence, "saveMessages").await?;
    }
    lock_owned_thread(&mut tx, thread_id, resource_id).await?;
    for (message, (thread_id, resource_id)) in messages.iter().zip(&owners) {
        upsert_owned_message(&mut tx, message, thread_id, resource_id).await?;
    }
    bump_threads(
        &mut tx,
        &distinct_threads(owners.iter().map(|(t, _)| (*t).to_owned()).collect()),
    )
    .await?;
    tx.commit().await?;
    echo_saved(messages, &owners)
}

/// Fails unless the thread exists and belongs to `resource_id`; holds its row lock.
async fn lock_owned_thread(
    tx: &mut Transaction<'_, Postgres>,
    thread_id: &str,
    resource_id: &str,
) -> Result<(), MemoryThreadError> {
    let sql = r#"SELECT 1 FROM public.mastra_threads WHERE id = $1 AND "resourceId" = $2 FOR UPDATE"#;
    let owned: Option<i32> = sqlx::query_scalar(&sql)
        .bind(thread_id)
        .bind(resource_id)
        .fetch_optional(&mut **tx)
        .await?;
    match owned {
        Some(_) => Ok(()),
        None => Err(MemoryThreadError::ResourceMismatch {
            thread_id: thread_id.to_owned(),
        }),
    }
}

/// Like [`upsert_message`], but an existing row is updated only when it already carries the
/// same thread and resource; otherwise the statement updates nothing and the batch fails.
async fn upsert_owned_message(
    tx: &mut Transaction<'_, Postgres>,
    message: &NewMessage<'_>,
    thread_id: &str,
    resource_id: &str,
) -> Result<(), MemoryThreadError> {
    let sql = format!(
        r#"INSERT INTO {MESSAGES}
               (id, thread_id, content, role, type, "resourceId", "createdAt", "createdAtZ")
           VALUES ($1, $2, $3, $4, $5, $6, ($7::timestamptz AT TIME ZONE 'UTC'), $7::timestamptz)
           ON CONFLICT (id) DO UPDATE SET
               thread_id = EXCLUDED.thread_id, content = EXCLUDED.content,
               role = EXCLUDED.role, type = EXCLUDED.type, "resourceId" = EXCLUDED."resourceId"
           WHERE {MESSAGES}.thread_id = EXCLUDED.thread_id
               AND {MESSAGES}."resourceId" IS NOT DISTINCT FROM EXCLUDED."resourceId""#
    );
    let saved = sqlx::query(&sql)
        .bind(message.id)
        .bind(thread_id)
        .bind(content_text(&JsValue::from(message.content)))
        .bind(message.role)
        .bind(message.msg_type.unwrap_or("v2"))
        .bind(resource_id)
        .bind(message.created_at)
        .execute(&mut **tx)
        .await?
        .rows_affected();
    match saved {
        1 => Ok(()),
        _ => Err(MemoryThreadError::MessageOwnedElsewhere {
            message_id: message.id.to_owned(),
        }),
    }
}

/// Returns each message's `(threadId, resourceId)`. Only the first message may name the
/// missing thread as "Thread ID is required"; later ones get the generic unexpected-error text.
fn check_inputs<'a>(
    messages: &[NewMessage<'a>],
) -> Result<Vec<(&'a str, &'a str)>, MemoryThreadError> {
    let invalid = |msg: &str| MemoryThreadError::InvalidArgument(msg.to_owned());
    messages
        .iter()
        .enumerate()
        .map(|(index, message)| {
            let thread_id = message.thread_id.filter(|t| !t.is_empty()).ok_or_else(|| {
                if index == 0 {
                    invalid("Thread ID is required")
                } else {
                    invalid(
                        "Expected to find a threadId for message, but couldn't find one. An unexpected error has occurred.",
                    )
                }
            })?;
            let resource_id = message.resource_id.filter(|r| !r.is_empty()).ok_or_else(|| {
                invalid(
                    "Expected to find a resourceId for message, but couldn't find one. An unexpected error has occurred.",
                )
            })?;
            Ok((thread_id, resource_id))
        })
        .collect()
}

/// Inserts a message or, on a known id, overwrites its owner, role, type and content.
/// `createdAt` is deliberately left as first written.
async fn upsert_message(
    tx: &mut Transaction<'_, Postgres>,
    message: &NewMessage<'_>,
    thread_id: &str,
    resource_id: &str,
) -> Result<(), MemoryThreadError> {
    let sql = format!(
        r#"INSERT INTO {MESSAGES}
               (id, thread_id, content, role, type, "resourceId", "createdAt", "createdAtZ")
           VALUES ($1, $2, $3, $4, $5, $6, ($7::timestamptz AT TIME ZONE 'UTC'), $7::timestamptz)
           ON CONFLICT (id) DO UPDATE SET
               thread_id = EXCLUDED.thread_id, content = EXCLUDED.content,
               role = EXCLUDED.role, type = EXCLUDED.type, "resourceId" = EXCLUDED."resourceId""#
    );
    sqlx::query(&sql)
        .bind(message.id)
        .bind(thread_id)
        .bind(content_text(&JsValue::from(message.content)))
        .bind(message.role)
        .bind(message.msg_type.unwrap_or("v2"))
        .bind(resource_id)
        .bind(message.created_at)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// Builds the echo: one entry per id (the last occurrence wins), sorted by createdAt ascending.
fn echo_saved(
    messages: &[NewMessage<'_>],
    owners: &[(&str, &str)],
) -> Result<Vec<SavedMessage>, MemoryThreadError> {
    let mut saved: Vec<SavedMessage> = Vec::new();
    for (message, (thread_id, resource_id)) in messages.iter().zip(owners) {
        let entry = SavedMessage {
            id: message.id.to_owned(),
            thread_id: (*thread_id).to_owned(),
            resource_id: (*resource_id).to_owned(),
            role: message.role.to_owned(),
            created_at: message.created_at.to_owned(),
            content: content_value(&JsValue::from(message.content)),
            msg_type: message.msg_type.map(str::to_owned),
        };
        match saved.iter_mut().find(|s| s.id == entry.id) {
            Some(slot) => *slot = entry,
            None => saved.push(entry),
        }
    }
    saved.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    Ok(saved)
}
