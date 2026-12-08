//! Column writers for the Work card rows `factory_work_items` and `factory_board_items`
//! (column contract: `whole-schema-work-items.sql`, `whole-schema-boards.sql`).
//!
//! Each writer takes the caller's connection, so the caller owns the transaction and the
//! surrounding policy (id and number allocation, parent validation, source reuse, retry). The
//! domain values (timestamps, stages, sessions, metadata, creator) are typed inputs, so each
//! path passes its own values and only the column list and its binds are shared.

use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use sqlx::{PgConnection, types::Json};

/// A `factory_work_items` row. The id is allocated by the database and returned.
pub struct WorkItemRow<'a> {
    pub org_id: &'a str,
    pub factory_project_id: &'a str,
    /// NOT NULL in the schema: `None` fails the insert as it did before.
    pub title: Option<&'a str>,
    pub description: Option<&'a str>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Inserts a work item at revision 1 and returns its database-allocated id.
pub async fn insert_work_item(
    conn: &mut PgConnection,
    row: &WorkItemRow<'_>,
) -> Result<String, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO factory_work_items \
           (id, org_id, factory_project_id, title, description, revision, created_at, updated_at) \
         VALUES (gen_random_uuid(), $1, $2, $3, $4, 1, $5, $6) RETURNING id::text",
    )
    .bind(row.org_id)
    .bind(row.factory_project_id)
    .bind(row.title)
    .bind(row.description)
    .bind(row.created_at)
    .bind(row.updated_at)
    .fetch_one(conn)
    .await
}

/// A `factory_board_items` row for one work item.
pub struct BoardItemRow<'a> {
    pub id: &'a str,
    pub org_id: &'a str,
    pub factory_project_id: &'a str,
    pub work_item_id: &'a str,
    pub board: &'a str,
    pub parent_board_item_id: Option<&'a str>,
    pub stages: Value,
    pub stage_history: Value,
    pub sessions: Map<String, Value>,
    pub metadata: Option<Map<String, Value>>,
    pub revision: i32,
    pub created_by: &'a str,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Inserts a board item. `changed_at` is the database clock, truncated to milliseconds.
pub async fn insert_board_item(
    conn: &mut PgConnection,
    row: &BoardItemRow<'_>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO factory_board_items \
           (id, org_id, factory_project_id, work_item_id, board, parent_board_item_id, stages, \
            stage_history, sessions, metadata, revision, created_by, created_at, updated_at, changed_at) \
         VALUES ($1::uuid, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, \
            date_trunc('milliseconds', clock_timestamp()))",
    )
    .bind(row.id)
    .bind(row.org_id)
    .bind(row.factory_project_id)
    .bind(row.work_item_id)
    .bind(row.board)
    .bind(row.parent_board_item_id)
    .bind(Json(&row.stages))
    .bind(Json(&row.stage_history))
    .bind(Json(&row.sessions))
    .bind(row.metadata.as_ref().map(Json))
    .bind(row.revision)
    .bind(row.created_by)
    .bind(row.created_at)
    .bind(row.updated_at)
    .execute(conn)
    .await?;
    Ok(())
}
