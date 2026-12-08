//! PostgreSQL storage for the integration reconciler: the project list, each board's shared cards,
//! and one card's metadata write. Port of the `@mastra/factory` work-item store reads and
//! `syncCard` write, behind [`factory_reconcile::kept_cards::KeptStorage`] and
//! [`factory_reconcile::issue_reconciler::WorkItemStore`].
//!
//! Tables are `factory_projects`, `factory_board_items` and `factory_work_item_sources`. A
//! provider other than GitHub, or a legacy review board, fails closed with a gap message; nothing
//! is written in that case.

mod mapping;

use std::collections::{BTreeMap, HashMap};

use async_trait::async_trait;
use factory_reconcile::card::Card;
use factory_reconcile::issue_reconciler::WorkItemStore;
use factory_reconcile::kept_cards::{KeptStorage, Project, Scope};
use serde_json::Value;
use sqlx::{PgConnection, PgPool, Row};

use crate::mapping::{BoardRow, SourceRow};

/// A PostgreSQL-backed work-item store over one connection pool.
#[derive(Clone)]
pub struct PgWorkItemStore {
    pool: PgPool,
}

impl PgWorkItemStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn storage_error(error: sqlx::Error) -> String {
    format!("storage: {error}")
}

/// Joins board rows with their sources, keeping the order the query returned them in.
fn group_rows(rows: &[sqlx::postgres::PgRow]) -> Result<Vec<BoardRow>, String> {
    let mut boards: Vec<BoardRow> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for row in rows {
        let work_item_id: String = row.try_get("work_item_id").map_err(storage_error)?;
        let position = match index.get(&work_item_id) {
            Some(position) => *position,
            None => {
                let board = BoardRow {
                    work_item_id: work_item_id.clone(),
                    factory_project_id: row.try_get("factory_project_id").map_err(storage_error)?,
                    board: row.try_get("board").map_err(storage_error)?,
                    stages: row.try_get::<Value, _>("stages").map_err(storage_error)?,
                    metadata: row.try_get("metadata").map_err(storage_error)?,
                    sources: Vec::new(),
                };
                boards.push(board);
                index.insert(work_item_id, boards.len() - 1);
                boards.len() - 1
            }
        };
        let source_id: Option<String> = row.try_get("source_id").map_err(storage_error)?;
        if source_id.is_some() {
            boards[position].sources.push(source_row(row)?);
        }
    }
    Ok(boards)
}

fn source_row(row: &sqlx::postgres::PgRow) -> Result<SourceRow, String> {
    Ok(SourceRow {
        id: row.try_get("source_id").map_err(storage_error)?,
        integration_id: row.try_get("integration_id").map_err(storage_error)?,
        source_type: row.try_get("source_type").map_err(storage_error)?,
        workspace_id: row.try_get("workspace_id").map_err(storage_error)?,
        external_id: row.try_get("external_id").map_err(storage_error)?,
        url: row.try_get("url").map_err(storage_error)?,
        metadata: row.try_get("source_metadata").map_err(storage_error)?,
        role: row.try_get("role").map_err(storage_error)?,
        revision: row.try_get("source_revision").map_err(storage_error)?,
    })
}

const SHARED_CARDS_SQL: &str = "\
SELECT b.work_item_id, b.factory_project_id, b.board, b.stages, b.metadata, \
       s.id::text AS source_id, s.integration_id, s.source_type, s.workspace_id, \
       s.external_id, s.url, s.metadata AS source_metadata, s.role, s.revision AS source_revision \
FROM factory_board_items b \
LEFT JOIN factory_work_item_sources s \
       ON s.org_id = b.org_id \
      AND s.factory_project_id = b.factory_project_id \
      AND s.work_item_id = b.work_item_id \
WHERE b.org_id = $1 AND b.factory_project_id = $2 \
ORDER BY b.created_at DESC, b.id DESC, s.created_at, s.id";

const ONE_CARD_SQL: &str = "\
SELECT b.work_item_id, b.factory_project_id, b.board, b.stages, b.metadata, \
       s.id::text AS source_id, s.integration_id, s.source_type, s.workspace_id, \
       s.external_id, s.url, s.metadata AS source_metadata, s.role, s.revision AS source_revision \
FROM factory_board_items b \
LEFT JOIN factory_work_item_sources s \
       ON s.org_id = b.org_id \
      AND s.factory_project_id = b.factory_project_id \
      AND s.work_item_id = b.work_item_id \
WHERE b.org_id = $1 AND b.work_item_id = $2 \
ORDER BY s.created_at, s.id";

#[async_trait]
impl KeptStorage for PgWorkItemStore {
    type Card = Card;

    async fn list_projects(&self) -> Result<Vec<Project>, String> {
        let rows = sqlx::query(
            "SELECT org_id, id::text AS id FROM factory_projects ORDER BY updated_at DESC, id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(storage_error)?;
        rows.iter()
            .map(|row| {
                Ok(Project {
                    org_id: row.try_get("org_id").map_err(storage_error)?,
                    id: row.try_get("id").map_err(storage_error)?,
                })
            })
            .collect()
    }

    async fn list_shared_cards(&self, scope: &Scope) -> Result<Vec<Card>, String> {
        let rows = sqlx::query(SHARED_CARDS_SQL)
            .bind(&scope.org_id)
            .bind(&scope.factory_project_id)
            .fetch_all(&self.pool)
            .await
            .map_err(storage_error)?;
        group_rows(&rows)?.iter().map(mapping::card).collect()
    }
}

/// One card sync: the metadata patch, an optional native title, and the revisions the caller read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SyncCardRequest {
    /// The metadata patch: `None` removes that key.
    pub metadata: BTreeMap<String, Option<Value>>,
    /// A new title for the card's work item.
    pub title: Option<String>,
    /// Writes only the keys the target does not have yet.
    pub fill_only: bool,
    /// The board revision the caller read; the sync is refused when it has moved.
    pub expected_revision: Option<i64>,
    /// The primary source revision the caller read; the sync is refused when it has moved.
    pub expected_source_revision: Option<i64>,
}

/// Why a card sync was refused.
#[derive(Clone, Debug, PartialEq)]
pub enum SyncCardError {
    /// A revision the caller expected no longer matches the stored one.
    Conflict(&'static str),
    /// A storage or data error.
    Other(String),
}

fn db(error: sqlx::Error) -> SyncCardError {
    SyncCardError::Other(storage_error(error))
}

/// Applies one card sync on the caller's connection, under the board row lock. Never commits: a
/// refused or failed sync rolls back when the caller drops its transaction.
pub async fn sync_card_in(
    tx: &mut PgConnection,
    org_id: &str,
    id: &str,
    request: SyncCardRequest,
) -> Result<(), SyncCardError> {
    let SyncCardRequest {
        metadata,
        title,
        fill_only,
        expected_revision,
        expected_source_revision,
    } = request;
    let Some(board) = sqlx::query(
        "SELECT factory_project_id, metadata, revision FROM factory_board_items \
             WHERE org_id = $1 AND work_item_id = $2 FOR UPDATE",
    )
    .bind(org_id)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?
    else {
        return Ok(());
    };
    let project_id: String = board.try_get("factory_project_id").map_err(db)?;
    let current: Option<Value> = board.try_get("metadata").map_err(db)?;
    let revision: i32 = board.try_get("revision").map_err(db)?;
    if expected_revision.is_some_and(|expected| expected != i64::from(revision)) {
        return Err(SyncCardError::Conflict("revision"));
    }
    let source_rows = sqlx::query(
            "SELECT id::text AS source_id, integration_id, source_type, workspace_id, external_id, url, \
                    metadata AS source_metadata, role, revision AS source_revision \
             FROM factory_work_item_sources \
             WHERE org_id = $1 AND factory_project_id = $2 AND work_item_id = $3 \
             ORDER BY created_at, id",
        )
        .bind(org_id)
        .bind(&project_id)
        .bind(id)
        .fetch_all(&mut *tx)
        .await
        .map_err(db)?;
    let sources = source_rows
        .iter()
        .map(|row| source_row(row).map_err(SyncCardError::Other))
        .collect::<Result<Vec<_>, _>>()?;
    let plan = mapping::sync_plan(
        current.as_ref(),
        &sources,
        &metadata,
        fill_only,
        expected_source_revision,
    )?;
    if let Some(write) = plan.source {
        sqlx::query(
            "UPDATE factory_work_item_sources \
                 SET key = $3, url = $4, state = $5, labels = $6, author = $7, metadata = $8, \
                     revision = revision + 1, synced_at = now(), updated_at = now() \
                 WHERE org_id = $1 AND id::text = $2",
        )
        .bind(org_id)
        .bind(&write.source_id)
        .bind(write.key)
        .bind(write.url)
        .bind(write.state)
        .bind(Value::Array(
            write.labels.into_iter().map(Value::String).collect(),
        ))
        .bind(write.author)
        .bind(Value::Object(write.metadata))
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        sqlx::query(
            "UPDATE factory_board_items SET changed_at = now() \
                 WHERE org_id = $1 AND work_item_id = $2",
        )
        .bind(org_id)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    }
    if let Some(title) = title.as_deref() {
        sqlx::query(
            "UPDATE factory_work_items SET title = $3, revision = revision + 1, updated_at = now() \
                 WHERE org_id = $1 AND id::text = $2",
        )
        .bind(org_id)
        .bind(id)
        .bind(title)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    }
    if let Some(next) = plan.board {
        sqlx::query(
            "UPDATE factory_board_items \
                 SET metadata = $3, revision = revision + 1, updated_at = now() \
                 WHERE org_id = $1 AND work_item_id = $2",
        )
        .bind(org_id)
        .bind(id)
        .bind(Value::Object(next))
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    } else if title.is_some() {
        sqlx::query(
            "UPDATE factory_board_items SET revision = revision + 1, updated_at = now() \
                 WHERE org_id = $1 AND work_item_id = $2",
        )
        .bind(org_id)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
    }
    Ok(())
}

impl PgWorkItemStore {
    /// Applies one card sync in its own transaction, under the board row lock.
    pub async fn sync_card_request(
        &self,
        org_id: &str,
        id: &str,
        request: SyncCardRequest,
    ) -> Result<(), SyncCardError> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        sync_card_in(&mut tx, org_id, id, request).await?;
        tx.commit().await.map_err(db)
    }
}

#[async_trait]
impl WorkItemStore for PgWorkItemStore {
    async fn get(&self, org_id: &str, id: &str) -> Result<Option<Card>, String> {
        let rows = sqlx::query(ONE_CARD_SQL)
            .bind(org_id)
            .bind(id)
            .fetch_all(&self.pool)
            .await
            .map_err(storage_error)?;
        group_rows(&rows)?.first().map(mapping::card).transpose()
    }

    async fn sync_card(
        &self,
        org_id: &str,
        id: &str,
        _user_id: &str,
        metadata: BTreeMap<String, Option<Value>>,
    ) -> Result<(), String> {
        self.sync_card_request(
            org_id,
            id,
            SyncCardRequest {
                metadata,
                ..SyncCardRequest::default()
            },
        )
        .await
        .map_err(|error| match error {
            SyncCardError::Conflict(what) => format!("revision conflict: {what}"),
            SyncCardError::Other(message) => message,
        })
    }
}
