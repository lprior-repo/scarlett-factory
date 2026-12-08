//! Message update and delete. Updates skip unknown ids and return the rows they touched;
//! a row with no fields to change is returned as stored and does not stamp its thread.
//! Content updates merge top-level keys shallowly, merging `metadata` key by key.
//! Like Mastra, only the first patch for an id applies, and an update that matches no
//! stored message returns early without checking the run fence.

use std::collections::HashSet;

use indexmap::IndexMap;
use serde_json::Value;
use sqlx::{PgPool, Postgres, Transaction};

use crate::js_value::{JsStr, JsValue, js_str, js_text, spread_into, truthy};
use crate::memory_messages::{
    MemoryMessage, bump_threads, content_text, distinct_threads, lock_message, parse_content,
};
use crate::memory_threads::{FENCES, MESSAGES, MemoryThreadError};
use crate::workflow_write_fence::{RunWriteFence, assert_claim_fence};

/// One partial update; `None` fields are left as stored.
#[derive(Clone, Copy, Debug)]
pub struct MessageUpdate<'a> {
    pub id: &'a str,
    pub thread_id: Option<&'a str>,
    pub resource_id: Option<&'a str>,
    pub role: Option<&'a str>,
    pub content: Option<&'a Value>,
}

/// Applies the first update per id in one fenced transaction; returns the resulting row for
/// each known id, in patch order.
pub async fn update_messages(
    pool: &PgPool,
    updates: &[MessageUpdate<'_>],
    fence: Option<RunWriteFence<'_>>,
) -> Result<Vec<MemoryMessage>, MemoryThreadError> {
    let first = first_per_id(updates);
    if first.is_empty() || !any_stored(pool, &first).await? {
        return Ok(Vec::new());
    }
    let mut tx = pool.begin().await?;
    if let Some(fence) = fence {
        assert_claim_fence(&mut tx, FENCES, fence, "updateMessages").await?;
    }
    let mut saved = Vec::new();
    let mut touched = Vec::new();
    for update in first {
        if let Some(row) = apply_update(&mut tx, update, &mut touched).await? {
            saved.push(row);
        }
    }
    bump_threads(&mut tx, &distinct_threads(touched)).await?;
    tx.commit().await?;
    Ok(saved)
}

/// Keeps the first patch for each id, as Mastra's `messages.find` does.
fn first_per_id<'u, 'a>(updates: &'u [MessageUpdate<'a>]) -> Vec<&'u MessageUpdate<'a>> {
    let mut seen = HashSet::new();
    updates.iter().filter(|u| seen.insert(u.id)).collect()
}

async fn any_stored(
    pool: &PgPool,
    updates: &[&MessageUpdate<'_>],
) -> Result<bool, MemoryThreadError> {
    let ids: Vec<&str> = updates.iter().map(|u| u.id).collect();
    let sql = format!("SELECT EXISTS (SELECT 1 FROM {MESSAGES} WHERE id = ANY($1))");
    Ok(sqlx::query_scalar(&sql).bind(ids).fetch_one(pool).await?)
}

/// Deletes messages by id, skipping unknown ids; optionally guarded by a run fence.
pub async fn delete_messages(
    pool: &PgPool,
    ids: &[&str],
    fence: Option<RunWriteFence<'_>>,
) -> Result<(), MemoryThreadError> {
    if ids.is_empty() {
        return Ok(());
    }
    let mut tx = pool.begin().await?;
    if let Some(fence) = fence {
        assert_claim_fence(&mut tx, FENCES, fence, "deleteMessages").await?;
    }
    let threads = owning_threads(&mut tx, ids).await?;
    let sql = format!("DELETE FROM {MESSAGES} WHERE id = ANY($1)");
    sqlx::query(&sql).bind(ids).execute(&mut *tx).await?;
    bump_threads(&mut tx, &distinct_threads(threads)).await?;
    tx.commit().await?;
    Ok(())
}

/// Reads only the owning thread ids, so rows whose content is not JSON still delete.
async fn owning_threads(
    tx: &mut Transaction<'_, Postgres>,
    ids: &[&str],
) -> Result<Vec<String>, MemoryThreadError> {
    let sql = format!("SELECT thread_id FROM {MESSAGES} WHERE id = ANY($1)");
    Ok(sqlx::query_scalar(&sql)
        .bind(ids)
        .fetch_all(&mut **tx)
        .await?)
}

async fn apply_update(
    tx: &mut Transaction<'_, Postgres>,
    update: &MessageUpdate<'_>,
    touched: &mut Vec<String>,
) -> Result<Option<MemoryMessage>, MemoryThreadError> {
    let Some(current) = lock_message(tx, update.id).await? else {
        return Ok(None);
    };
    let changes_nothing = update.thread_id.is_none()
        && update.resource_id.is_none()
        && update.role.is_none()
        && update.content.is_none();
    if changes_nothing {
        return Ok(Some(current));
    }
    touched.push(current.thread_id.clone());
    let mut next = current;
    if let Some(thread_id) = update.thread_id {
        next.thread_id = thread_id.to_owned();
    }
    if let Some(resource_id) = update.resource_id {
        next.resource_id = Some(resource_id.to_owned());
    }
    if let Some(role) = update.role {
        next.role = role.to_owned();
    }
    let content = match update.content {
        Some(patch) => {
            let (text, value) = content_update(std::mem::take(&mut next.content), patch)?;
            next.content = value;
            ContentBind::Set(text)
        }
        None => ContentBind::Keep,
    };
    touched.push(next.thread_id.clone());
    write_row(tx, &next, &content).await?;
    Ok(Some(next))
}

/// How an update writes the content column: left alone, or set to this text (`None` is NULL).
enum ContentBind {
    Keep,
    Set(Option<String>),
}

async fn write_row(
    tx: &mut Transaction<'_, Postgres>,
    row: &MemoryMessage,
    content: &ContentBind,
) -> Result<(), MemoryThreadError> {
    let sql = match content {
        ContentBind::Set(_) => format!(
            r#"UPDATE {MESSAGES} SET thread_id = $2, "resourceId" = $3, role = $4, content = $5
           WHERE id = $1"#
        ),
        ContentBind::Keep => format!(
            r#"UPDATE {MESSAGES} SET thread_id = $2, "resourceId" = $3, role = $4
           WHERE id = $1"#
        ),
    };
    let query = sqlx::query(&sql)
        .bind(&row.id)
        .bind(&row.thread_id)
        .bind(&row.resource_id)
        .bind(&row.role);
    let query = match content {
        ContentBind::Set(text) => query.bind(text.as_deref()),
        ContentBind::Keep => query,
    };
    query.execute(&mut **tx).await?;
    Ok(())
}

/// Content as the store writes it. A truthy patch merges into the stored value and is written
/// as JSON; a falsy patch is written as its raw text, as the generic column write does, and
/// reads back parsed. Returns the column text (`None` is SQL NULL) and the value read back.
fn content_update(
    old: JsValue,
    patch: &Value,
) -> Result<(Option<String>, JsValue), MemoryThreadError> {
    let patch = JsValue::from(patch);
    if !truthy(&patch) {
        let text = falsy_text(&patch);
        let value = text.as_deref().map_or(JsValue::Null, parse_content);
        return Ok((text, value));
    }
    let merged = merge_content(old, &patch);
    Ok((Some(content_text(&merged)), merged))
}

/// PostgreSQL text for a falsy JS value: `0`, `false`, `""`, or NULL for `null`.
fn falsy_text(patch: &JsValue) -> Option<String> {
    match patch {
        JsValue::Bool(_) => Some("false".to_owned()),
        JsValue::Number(_) => Some("0".to_owned()),
        JsValue::Str(units) => Some(js_text(units)),
        JsValue::Null | JsValue::Array(_) | JsValue::Object(_) => None,
    }
}

/// `{...old, ...patch}`; `metadata` is also spread key by key when both sides hold a truthy one.
fn merge_content(old: JsValue, patch: &JsValue) -> JsValue {
    let mut base: IndexMap<JsStr, JsValue> = IndexMap::new();
    spread_into(&mut base, &old);
    spread_into(&mut base, patch);
    if let (Some(old_meta), Some(new_meta)) = (metadata_of(&old), metadata_of(patch)) {
        let mut meta: IndexMap<JsStr, JsValue> = IndexMap::new();
        spread_into(&mut meta, old_meta);
        spread_into(&mut meta, new_meta);
        base.insert(js_str("metadata"), JsValue::Object(meta));
    }
    JsValue::Object(base)
}

/// The truthy `metadata` property of an object value, if it has one.
fn metadata_of(value: &JsValue) -> Option<&JsValue> {
    value.get("metadata").filter(|meta| truthy(meta))
}
