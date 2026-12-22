use indexmap::IndexMap;
use sqlx::{Postgres, Row, Transaction, postgres::PgRow};

use crate::pg::js_json::parse_js;
use crate::pg::js_value::{JsStr, JsValue, js_str, js_stringify, js_text};
use crate::pg::memory_threads::{MESSAGES, MemoryThreadError, THREADS, not_found};

pub(crate) const MESSAGE_COLUMNS: &str = r#"id, thread_id, content, role, type, "resourceId",
    to_char(COALESCE("createdAtZ" AT TIME ZONE 'UTC', "createdAt"), 'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS created_at"#;

pub(crate) const ORDER_KEY: &str = r#"COALESCE("createdAtZ" AT TIME ZONE 'UTC', "createdAt")"#;
pub(crate) const RAW_CREATED_AT: &str = r#""createdAt""#;

#[derive(Clone, Debug, PartialEq)]
pub struct MemoryMessage {
    pub id: String,
    pub thread_id: String,
    pub resource_id: Option<String>,
    pub role: String,
    pub content: JsValue,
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

pub(crate) fn listed(mut message: MemoryMessage) -> MemoryMessage {
    let is_v2 = matches!(message.content.get("format"), Some(JsValue::Number(n)) if n.as_f64() == Some(2.0));
    if !is_v2 {
        message.content = match message.content {
            JsValue::Str(text) => v2_document(Some(text)),
            _ => v2_document(None),
        };
        message.msg_type = None;
    }
    message
}

pub(crate) fn content_text(content: &JsValue) -> String {
    match content {
        JsValue::Str(units) => js_text(units),
        other => js_stringify(other),
    }
}

pub(crate) fn parse_content(text: &str) -> JsValue {
    parse_js(text).unwrap_or_else(|| JsValue::string(text))
}

pub(crate) fn content_value(content: &JsValue) -> JsValue {
    match content {
        JsValue::Str(units) => v2_view(parse_content(&js_text(units))),
        other => other.clone(),
    }
}

pub(crate) fn v2_view(value: JsValue) -> JsValue {
    match value {
        JsValue::Str(text) => v2_document(Some(text)),
        other => other,
    }
}

fn v2_document(text: Option<JsStr>) -> JsValue {
    let mut doc = IndexMap::new();
    doc.insert(js_str("format"), JsValue::Number(2.into()));
    match text {
        Some(units) => {
            let mut part = IndexMap::new();
            part.insert(js_str("type"), JsValue::string("text"));
            part.insert(js_str("text"), JsValue::Str(units.clone()));
            doc.insert(js_str("parts"), JsValue::Array(vec![JsValue::Object(part)]));
            doc.insert(js_str("content"), JsValue::Str(units));
        }
        None => {
            doc.insert(js_str("parts"), JsValue::Array(Vec::new()));
        }
    }
    JsValue::Object(doc)
}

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

pub(crate) async fn lock_message(
    tx: &mut Transaction<'_, Postgres>,
    id: &str,
) -> Result<Option<MemoryMessage>, MemoryThreadError> {
    let sql = format!("SELECT {MESSAGE_COLUMNS} FROM {MESSAGES} WHERE id = $1 FOR UPDATE");
    let row = sqlx::query(&sql).bind(id).fetch_optional(&mut **tx).await?;
    row.as_ref().map(message_from_row).transpose()
}

pub(crate) fn distinct_threads(mut threads: Vec<String>) -> Vec<String> {
    threads.sort();
    threads.dedup();
    threads
}
