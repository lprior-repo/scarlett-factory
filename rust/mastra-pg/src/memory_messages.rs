//! Mastra memory message rows: shared projection, content encoding and thread activity stamps.

use serde_json::Value;
use sqlx::{Postgres, Row, Transaction, postgres::PgRow};

use crate::memory_threads::{MESSAGES, MemoryThreadError, THREADS, not_found};

/// Shared projection; `createdAt` prefers the timezone column, as Mastra's reader does.
pub(crate) const MESSAGE_COLUMNS: &str = r#"id, thread_id, content, role, type, "resourceId",
    to_char(COALESCE("createdAtZ" AT TIME ZONE 'UTC', "createdAt"), 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS created_at"#;

/// Timestamp key for date-range filters, as Mastra's date filter reads it.
pub(crate) const ORDER_KEY: &str = r#"COALESCE("createdAtZ" AT TIME ZONE 'UTC', "createdAt")"#;
/// Ordering key of list and include windows: Mastra orders by the raw `createdAt` column.
pub(crate) const RAW_CREATED_AT: &str = r#""createdAt""#;

/// A stored message; `content` is the parsed JSON document.
#[derive(Clone, Debug, PartialEq)]
pub struct MemoryMessage {
    pub id: String,
    pub thread_id: String,
    pub resource_id: Option<String>,
    pub role: String,
    pub content: Value,
    pub msg_type: String,
    pub created_at: String,
}

pub(crate) fn message_from_row(row: &PgRow) -> Result<MemoryMessage, MemoryThreadError> {
    let content: String = row.try_get("content")?;
    Ok(MemoryMessage {
        id: row.try_get("id")?,
        thread_id: row.try_get("thread_id")?,
        resource_id: row.try_get("resourceId")?,
        role: row.try_get("role")?,
        content: parse_content(&content),
        msg_type: row.try_get("type")?,
        created_at: row.try_get("created_at")?,
    })
}

/// Stored content is JSON text; a string input is kept as its own text, as Mastra does.
pub(crate) fn content_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// Parses stored or string content into the JSON document a reader sees; text that is not
/// JSON (legacy plaintext rows) is returned as a string, as Mastra does.
pub(crate) fn parse_content(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_owned()))
}

/// Echo form of an input content: string content is parsed, objects pass through.
pub(crate) fn content_value(content: &Value) -> Value {
    match content {
        Value::String(text) => parse_content(text),
        other => other.clone(),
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
