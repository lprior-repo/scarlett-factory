//! Message update and delete. Updates skip unknown ids and return the rows they touched;
//! a row with no fields to change is returned as stored and does not stamp its thread.
//! Content updates merge top-level keys shallowly, merging `metadata` key by key.

use serde_json::{Map, Value};
use sqlx::{PgPool, Postgres, Transaction};

use crate::memory_messages::{
    MemoryMessage, bump_threads, content_text, distinct_threads, lock_message,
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

/// Applies updates in one transaction; returns the resulting row for each known id.
pub async fn update_messages(
    pool: &PgPool,
    updates: &[MessageUpdate<'_>],
) -> Result<Vec<MemoryMessage>, MemoryThreadError> {
    if updates.is_empty() {
        return Ok(Vec::new());
    }
    let mut tx = pool.begin().await?;
    let mut saved = Vec::new();
    let mut touched = Vec::new();
    for update in updates {
        if let Some(row) = apply_update(&mut tx, update, &mut touched).await? {
            saved.push(row);
        }
    }
    bump_threads(&mut tx, &distinct_threads(touched)).await?;
    tx.commit().await?;
    Ok(saved)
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
    let mut touched = Vec::new();
    for &id in ids {
        if let Some(row) = lock_message(&mut tx, id).await? {
            let sql = format!("DELETE FROM {MESSAGES} WHERE id = $1");
            sqlx::query(&sql).bind(id).execute(&mut *tx).await?;
            touched.push(row.thread_id);
        }
    }
    bump_threads(&mut tx, &distinct_threads(touched)).await?;
    tx.commit().await?;
    Ok(())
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
    if let Some(patch) = update.content {
        next.content = merge_content(std::mem::take(&mut next.content), patch);
    }
    touched.push(next.thread_id.clone());
    write_row(tx, &next).await?;
    Ok(Some(next))
}

async fn write_row(
    tx: &mut Transaction<'_, Postgres>,
    row: &MemoryMessage,
) -> Result<(), MemoryThreadError> {
    let sql = format!(
        r#"UPDATE {MESSAGES} SET thread_id = $2, "resourceId" = $3, role = $4, content = $5
           WHERE id = $1"#
    );
    sqlx::query(&sql)
        .bind(&row.id)
        .bind(&row.thread_id)
        .bind(&row.resource_id)
        .bind(&row.role)
        .bind(content_text(&row.content))
        .execute(&mut **tx)
        .await?;
    Ok(())
}

/// Shallow top-level merge; a `metadata` object is merged key by key. Non-object content is replaced.
fn merge_content(old: Value, patch: &Value) -> Value {
    match (old, patch) {
        (Value::Object(mut base), Value::Object(incoming)) => {
            for (key, value) in incoming {
                merge_key(&mut base, key, value);
            }
            Value::Object(base)
        }
        (_, patch) => patch.clone(),
    }
}

fn merge_key(base: &mut Map<String, Value>, key: &str, value: &Value) {
    if let (Some(Value::Object(existing)), Value::Object(incoming)) =
        (base.get_mut(key).filter(|_| key == "metadata"), value)
    {
        existing.extend(incoming.clone());
        return;
    }
    base.insert(key.to_owned(), value.clone());
}
