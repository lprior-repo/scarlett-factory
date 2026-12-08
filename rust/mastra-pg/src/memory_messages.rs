//! Mastra memory message rows: shared projection, content encoding and thread activity stamps.

use serde_json::Value;
use sqlx::{Postgres, Row, Transaction, postgres::PgRow};

use crate::js_value::js_stringify;
use crate::memory_threads::{MESSAGES, MemoryThreadError, THREADS, not_found};

/// Shared projection; `createdAt` prefers the timezone column, as Mastra's reader does.
pub(crate) const MESSAGE_COLUMNS: &str = r#"id, thread_id, content, role, type, "resourceId",
    to_char(COALESCE("createdAtZ" AT TIME ZONE 'UTC', "createdAt"), 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS created_at"#;

/// Timestamp key for date-range filters, as Mastra's date filter reads it.
pub(crate) const ORDER_KEY: &str = r#"COALESCE("createdAtZ" AT TIME ZONE 'UTC', "createdAt")"#;
/// Ordering key of list and include windows: Mastra orders by the raw `createdAt` column.
pub(crate) const RAW_CREATED_AT: &str = r#""createdAt""#;

/// A stored message; `content` is the parsed stored document (the base for merges).
/// List outputs go through [`listed`], which applies Mastra's message-list view.
#[derive(Clone, Debug, PartialEq)]
pub struct MemoryMessage {
    pub id: String,
    pub thread_id: String,
    pub resource_id: Option<String>,
    pub role: String,
    pub content: Value,
    pub msg_type: Option<String>,
    pub created_at: String,
}

pub(crate) fn message_from_row(row: &PgRow) -> Result<MemoryMessage, MemoryThreadError> {
    let raw: String = row.try_get("content")?;
    Ok(MemoryMessage {
        id: row.try_get("id")?,
        thread_id: row.try_get("thread_id")?,
        resource_id: row.try_get("resourceId")?,
        role: row.try_get("role")?,
        content: parse_content(&raw),
        msg_type: Some(row.try_get("type")?),
        created_at: row.try_get("created_at")?,
    })
}

/// Mastra's message-list view (`MessageList` on parsed rows): content that is not a `format: 2`
/// object is rebuilt — strings as the v2 text document, other values as an empty v2 document —
/// and a rebuilt row loses its `type`. Stored `format: 2` objects keep their stored `type`.
pub(crate) fn listed(mut message: MemoryMessage) -> MemoryMessage {
    let is_v2 = matches!(&message.content, Value::Object(map) if map.get("format") == Some(&Value::from(2)));
    if !is_v2 {
        message.content = match message.content {
            Value::String(text) => v2_view(Value::String(text)),
            _ => serde_json::json!({ "format": 2, "parts": [] }),
        };
        message.msg_type = None;
    }
    message
}

/// Stored content is JSON text; a string input is kept as its own text, as Mastra does.
pub(crate) fn content_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        other => js_stringify(other),
    }
}

/// Parses stored or string content into the JSON document a reader sees; text that is not
/// JSON (legacy plaintext rows) is returned as a string, as Mastra does.
pub(crate) fn parse_content(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_owned()))
}

/// Echo form of an input content: string content is parsed and viewed as v2, objects pass through.
pub(crate) fn content_value(content: &Value) -> Value {
    match content {
        Value::String(text) => v2_view(parse_content(text)),
        other => other.clone(),
    }
}

/// Mastra's message-list view of string content: the v2 document wrapping the text.
pub(crate) fn v2_view(value: Value) -> Value {
    match value {
        Value::String(text) => serde_json::json!({
            "format": 2,
            "parts": [{ "type": "text", "text": text }],
            "content": text,
        }),
        other => other,
    }
}

/// Stamps `updatedAt` to now on each listed thread; duplicate ids are harmless.
pub(crate) async fn bump_threads(
    tx: &mut Transaction<'_, Postgres>,
    thread_ids: &[String],
) -> Result<(), MemoryThreadError> {
    let sql = format!(
        r#"UPDATE {THREADS} SET "updatedAt" = (now() AT TIME ZONE 'UTC'), "updatedAtZ" = now()
           WHERE id = ANY($1)"#
    );
    sqlx::query(&sql)
        .bind(thread_ids)
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// Fails with `NotFound` unless the thread row exists.
pub(crate) async fn assert_thread_exists(
    tx: &mut Transaction<'_, Postgres>,
    thread_id: &str,
) -> Result<(), MemoryThreadError> {
    let sql = format!("SELECT EXISTS (SELECT 1 FROM {THREADS} WHERE id = $1)");
    let exists: bool = sqlx::query_scalar(&sql)
        .bind(thread_id)
        .fetch_one(&mut **tx)
        .await?;
    if exists {
        Ok(())
    } else {
        Err(not_found(thread_id))
    }
}

/// Reads one message by id inside the transaction, locking the row for update.
pub(crate) async fn lock_message(
    tx: &mut Transaction<'_, Postgres>,
    id: &str,
) -> Result<Option<MemoryMessage>, MemoryThreadError> {
    let sql = format!("SELECT {MESSAGE_COLUMNS} FROM {MESSAGES} WHERE id = $1 FOR UPDATE");
    let row = sqlx::query(&sql).bind(id).fetch_optional(&mut **tx).await?;
    row.as_ref().map(message_from_row).transpose()
}

/// Sorted, duplicate-free thread ids for one `updatedAt` stamp.
pub(crate) fn distinct_threads(mut threads: Vec<String>) -> Vec<String> {
    threads.sort();
    threads.dedup();
    threads
}
