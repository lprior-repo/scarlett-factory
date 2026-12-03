//! Native scoped Factory card reads. Whole-board and other filters remain with Factory.

use std::borrow::Cow;

use serde_json::Value;
use sqlx::{PgPool, Row};

use super::factory_projects::is_uuid;
use super::factory_work_item_wire::{CardWireError, versioned_card};

const MAX_WORK_ITEM_IDS: usize = 100;
const PROJECT_EXISTS: &str =
    "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE org_id = $1 AND id = $2::uuid)";
const LEGACY_TABLE_EXISTS: &str = "SELECT to_regclass('work_items') IS NOT NULL";

// The oracle assembles all cards before selecting IDs; an unmatched work row anywhere in
// this project makes that assembly fail. Review cards also need the legacy board projection.
const NEEDS_ORACLE: &str = "SELECT EXISTS (\
    SELECT 1 FROM factory_board_items b \
    LEFT JOIN factory_work_items w ON w.id::text = b.work_item_id \
        AND w.org_id = b.org_id AND w.factory_project_id = b.factory_project_id \
    WHERE b.org_id = $1 AND b.factory_project_id = $2 \
        AND (w.id IS NULL OR b.board = 'review'))";

const SELECT_BY_ID: &str = "SELECT to_jsonb(b) AS board, to_jsonb(w) AS work, \
    (SELECT COALESCE(jsonb_agg(to_jsonb(s) ORDER BY s.created_at, s.id), '[]'::jsonb) \
        FROM factory_work_item_sources s WHERE s.work_item_id = b.work_item_id) AS sources \
    FROM factory_board_items b \
    JOIN factory_work_items w ON w.id::text = b.work_item_id \
        AND w.org_id = b.org_id AND w.factory_project_id = b.factory_project_id \
    WHERE b.org_id = $1 AND b.factory_project_id = $2 AND b.id::text = ANY($3) \
    ORDER BY b.created_at DESC, b.id DESC";

#[derive(Debug)]
pub(super) enum WorkItemRead {
    Part(Vec<Value>),
    ProjectNotFound,
    InvalidWorkItemId,
    Delegate,
}

#[derive(Debug, thiserror::Error)]
pub(super) enum WorkItemReadError {
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
    #[error(transparent)]
    Wire(#[from] CardWireError),
    #[error("the source aggregate is not an array")]
    Sources,
}

pub(super) async fn get(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    query: &[(Cow<'_, str>, Cow<'_, str>)],
) -> Result<WorkItemRead, WorkItemReadError> {
    let mut ids = Vec::new();
    for (key, value) in query {
        match key.as_ref() {
            "workItemId" if ids.len() <= MAX_WORK_ITEM_IDS => ids.push(value.as_ref()),
            "sessionId" | "scope" | "started" | "q" | "limit" | "source" => {
                // Query error ordering and filters outside the ID shape are vendor behavior.
                return Ok(WorkItemRead::Delegate);
            }
            // The oracle ignores unrecognized keys and discards `since` on a scoped read.
            _ => {}
        }
    }
    if ids.is_empty() {
        return Ok(WorkItemRead::Delegate);
    }
    if !is_uuid(project_id) {
        return Ok(WorkItemRead::ProjectNotFound);
    }
    if project_id.bytes().any(|byte| byte.is_ascii_uppercase()) {
        // Project lookups are UUID-typed, but the card scope is the raw text.
        return Ok(WorkItemRead::Delegate);
    }
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let exists: bool = sqlx::query_scalar(PROJECT_EXISTS)
        .bind(org_id)
        .bind(project_id)
        .fetch_one(&mut *tx)
        .await?;
    if !exists {
        return Ok(WorkItemRead::ProjectNotFound);
    }
    if ids.len() > MAX_WORK_ITEM_IDS || !ids.iter().all(|id| is_uuid(id)) {
        return Ok(WorkItemRead::InvalidWorkItemId);
    }
    let legacy: bool = sqlx::query_scalar(LEGACY_TABLE_EXISTS)
        .fetch_one(&mut *tx)
        .await?;
    if legacy {
        return Ok(WorkItemRead::Delegate);
    }
    let needs_oracle: bool = sqlx::query_scalar(NEEDS_ORACLE)
        .bind(org_id)
        .bind(project_id)
        .fetch_one(&mut *tx)
        .await?;
    if needs_oracle {
        return Ok(WorkItemRead::Delegate);
    }
    let rows = sqlx::query(SELECT_BY_ID)
        .bind(org_id)
        .bind(project_id)
        .bind(&ids)
        .fetch_all(&mut *tx)
        .await?;
    tx.commit().await?;

    let mut cards = Vec::with_capacity(rows.len());
    for row in rows {
        let board = row.try_get("board")?;
        let work = row.try_get("work")?;
        let aggregate: Value = row.try_get("sources")?;
        let sources = aggregate.as_array().ok_or(WorkItemReadError::Sources)?;
        if sources.iter().any(|source| {
            source.get("org_id").and_then(Value::as_str) != Some(org_id)
                || source.get("factory_project_id").and_then(Value::as_str) != Some(project_id)
        }) {
            return Ok(WorkItemRead::Delegate);
        }
        cards.push(versioned_card(&board, &work, sources)?);
    }
    Ok(WorkItemRead::Part(cards))
}
