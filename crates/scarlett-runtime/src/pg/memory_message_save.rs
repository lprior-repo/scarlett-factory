use serde_json::Value;
use sqlx::{PgPool, Postgres, Transaction};

use crate::pg::js_value::JsValue;

use crate::pg::memory_messages::{
    assert_thread_exists, bump_threads, content_text, content_value, distinct_threads,
};
use crate::pg::memory_threads::{FENCES, MESSAGES, MemoryThreadError};
use crate::pg::workflow_write_fence::{RunWriteFence, assert_claim_fence};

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
        .bind(match message.msg_type {
            Some(msg_type) => msg_type,
            None => "v2",
        })
        .bind(resource_id)
        .bind(message.created_at)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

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
