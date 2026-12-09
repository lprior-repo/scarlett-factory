//! Controller turn rows over the canonical Mastra thread and message tables: the rows a
//! finished turn stores, and the rows the next turn reads back as history. A row is the
//! storage form with camel-case keys (`id`, `threadId`, `resourceId`, `role`, `type`,
//! `createdAt`, `content`); its `content` is the stored JSON document, transported as is.

use serde_json::{Map, Value};
use sqlx::{PgPool, Row, postgres::PgRow};
use thiserror::Error;

use crate::js_json::parse_js;
use crate::js_value::{JsStr, JsValue, js_text};
use crate::memory_message_save::NewMessage;
use crate::memory_messages::MESSAGE_COLUMNS;
use crate::memory_threads::{MESSAGES, MemoryThreadError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ControllerThreadScope<'a> {
    pub thread_id: &'a str,
    pub resource_id: &'a str,
}

#[derive(Debug, Error)]
pub enum TurnRowError {
    #[error(transparent)]
    Thread(#[from] MemoryThreadError),
    #[error(
        "Message {message_id} is stored for a different thread or resource; nothing was saved"
    )]
    MessageOwnedElsewhere { message_id: String },
}

pub async fn load_turn_rows(
    pool: &PgPool,
    scope: ControllerThreadScope<'_>,
) -> Result<Vec<Value>, MemoryThreadError> {
    let sql = format!(
        r#"SELECT {MESSAGE_COLUMNS} FROM {MESSAGES}
           WHERE thread_id = $1 AND "resourceId" = $2
           ORDER BY "createdAt" ASC, id ASC"#
    );
    let rows = sqlx::query(&sql)
        .bind(scope.thread_id)
        .bind(scope.resource_id)
        .fetch_all(pool)
        .await?;
    rows.iter().map(turn_row).collect()
}

pub async fn save_turn_rows(
    pool: &PgPool,
    scope: ControllerThreadScope<'_>,
    rows: &[Value],
) -> Result<Vec<Value>, TurnRowError> {
    let messages = rows.iter().map(|row| message_of(scope, row)).collect::<Result<Vec<_>, _>>()?;
    crate::memory_message_save::save_owned_messages(
        pool,
        scope.thread_id,
        scope.resource_id,
        &messages,
        None,
    )
    .await?;
    load_turn_rows(pool, scope).await.map_err(TurnRowError::Thread)
}

fn message_of<'a>(
    scope: ControllerThreadScope<'a>,
    row: &'a Value,
) -> Result<NewMessage<'a>, TurnRowError> {
    let invalid = |msg: &str| {
        TurnRowError::Thread(MemoryThreadError::InvalidArgument(msg.to_owned()))
    };
    let id = str_field(row, "id").ok_or_else(|| invalid("Message id is required"))?;
    let role = str_field(row, "role").ok_or_else(|| invalid("Message role is required"))?;
    let created_at = str_field(row, "createdAt")
        .ok_or_else(|| invalid("Message createdAt is required"))?;
    let content = row
        .get("content")
        .ok_or_else(|| invalid("Message content is required"))?;
    let thread_id =
        str_field(row, "threadId").ok_or_else(|| invalid("Thread ID is required"))?;
    let resource_id = str_field(row, "resourceId").ok_or_else(|| {
        invalid(
            "Expected to find a resourceId for message, but couldn't find one. An unexpected error has occurred.",
        )
    })?;
    if thread_id != scope.thread_id || resource_id != scope.resource_id {
        return Err(TurnRowError::MessageOwnedElsewhere {
            message_id: id.to_owned(),
        });
    }
    Ok(NewMessage {
        id,
        thread_id: Some(thread_id),
        resource_id: Some(resource_id),
        role,
        content,
        created_at,
        msg_type: row.get("type").and_then(Value::as_str),
    })
}

fn turn_row(row: &PgRow) -> Result<Value, MemoryThreadError> {
    let content: String = row.try_get("content")?;
    let resource_id: Option<String> = row.try_get("resourceId")?;
    Ok(Value::Object(Map::from_iter([
        (
            "id".to_owned(),
            Value::String(row.try_get::<String, _>("id")?),
        ),
        (
            "threadId".to_owned(),
            Value::String(row.try_get::<String, _>("thread_id")?),
        ),
        (
            "resourceId".to_owned(),
            resource_id.map_or(Value::Null, Value::String),
        ),
        (
            "role".to_owned(),
            Value::String(row.try_get::<String, _>("role")?),
        ),
        (
            "type".to_owned(),
            Value::String(row.try_get::<String, _>("type")?),
        ),
        (
            "createdAt".to_owned(),
            Value::String(row.try_get::<String, _>("created_at")?),
        ),
        ("content".to_owned(), stored_content(&content)),
    ])))
}

/// Stored content is JSON text, or a plain string for legacy rows.
fn stored_content(text: &str) -> Value {
    match parse_js(text).map(|parsed| js_to_json(&parsed)) {
        Some(value) => value,
        None => Value::String(text.to_owned()),
    }
}

fn str_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn js_to_json(value: &JsValue) -> Value {
    match value {
        JsValue::Null => Value::Null,
        JsValue::Bool(flag) => Value::Bool(*flag),
        JsValue::Number(number) => Value::Number(number.clone()),
        JsValue::Str(units) => Value::String(js_text(units)),
        JsValue::Array(items) => Value::Array(items.iter().map(js_to_json).collect()),
        JsValue::Object(entries) => Value::Object(
            entries
                .iter()
                .map(|(key, value): &(JsStr, JsValue)| (js_text(key), js_to_json(value)))
                .collect(),
        ),
    }
}
