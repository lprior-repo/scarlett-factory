//! PostgreSQL reads for the Factory open-run ledger.
//!
//! The storage contract is ported from `storage/domains/open-runs/base.js`:
//! imported kickoff ids count as known, closed rows remain addressable by `get`,
//! and thread listings include ended rows until they are closed.

use std::collections::HashSet;

use serde::Serialize;
use sqlx::{PgPool, Row, postgres::PgRow};

#[derive(Debug, thiserror::Error)]
pub enum FactoryOpenRunsError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// Public run fields returned by the original `toRun` row adapter.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FactoryOpenRun {
    pub kickoff_id: String,
    pub binding_id: String,
    pub role: String,
    pub started_by: String,
    pub org_id: String,
    pub factory_project_id: String,
    pub work_item_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub work_item_name: Option<String>,
    pub session_id: String,
    pub thread_id: String,
    pub branch: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heartbeat_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
}

/// The end record exposed by `get` only when both source columns are non-null.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FactoryOpenRunEnd {
    pub reason: String,
    pub ended_at: i64,
}

/// One ledger row as returned by `get`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FactoryOpenRunView {
    pub run: FactoryOpenRun,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end: Option<FactoryOpenRunEnd>,
}

/// The IDs already represented by a run row or a legacy-import marker.
///
/// The JavaScript method returns a `Set`; only membership is defined by its contract.
/// Its native `OpenRunLedger` consumer takes a `Vec<String>` but does not rely on the
/// order, so matching request IDs are emitted in request order for deterministic output.
pub async fn known(
    pool: &PgPool,
    kickoff_ids: &[String],
) -> Result<Vec<String>, FactoryOpenRunsError> {
    if kickoff_ids.is_empty() {
        return Ok(Vec::new());
    }

    let (run_rows, import_rows) = tokio::join!(
        sqlx::query("SELECT kickoff_id FROM \"factory_open_runs\" WHERE \"kickoff_id\" = ANY($1)",)
            .bind(kickoff_ids)
            .fetch_all(pool),
        sqlx::query(
            "SELECT kickoff_id FROM \"factory_open_run_imports\" WHERE \"kickoff_id\" = ANY($1)",
        )
        .bind(kickoff_ids)
        .fetch_all(pool),
    );
    let run_rows = run_rows?;
    let import_rows = import_rows?;
    let mut found_ids = run_rows
        .iter()
        .chain(import_rows.iter())
        .map(|row| row.try_get::<String, _>("kickoff_id"))
        .collect::<Result<HashSet<_>, _>>()?;
    let known_ids = kickoff_ids
        .iter()
        .filter_map(|kickoff_id| found_ids.take(kickoff_id.as_str()))
        .collect();
    Ok(known_ids)
}

/// Returns a run by kickoff id, including a retained closed row and its end.
pub async fn get(
    pool: &PgPool,
    kickoff_id: &str,
) -> Result<Option<FactoryOpenRunView>, FactoryOpenRunsError> {
    let row = sqlx::query("SELECT * FROM \"factory_open_runs\" WHERE \"kickoff_id\" = $1 LIMIT $2")
        .bind(kickoff_id)
        .bind(1_i64)
        .fetch_optional(pool)
        .await?;
    match row {
        Some(row) => Ok(Some(view_from_row(&row)?)),
        None => Ok(None),
    }
}

/// Lists all not-yet-closed rows for a thread, oldest first; ended rows remain visible.
pub async fn list_by_thread(
    pool: &PgPool,
    thread_id: &str,
) -> Result<Vec<FactoryOpenRun>, FactoryOpenRunsError> {
    let rows = sqlx::query(
        "SELECT * FROM \"factory_open_runs\" WHERE \"thread_id\" = $1 \
         AND \"closed_at\" IS NULL ORDER BY \"created_at\" ASC, \"kickoff_id\" ASC",
    )
    .bind(thread_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(run_from_row)
        .collect::<Result<Vec<_>, _>>()?)
}

/// Lists rows without a recorded end or closure for a thread, oldest first.
pub async fn list_running(
    pool: &PgPool,
    thread_id: &str,
) -> Result<Vec<FactoryOpenRun>, FactoryOpenRunsError> {
    let rows = sqlx::query(
        "SELECT * FROM \"factory_open_runs\" WHERE \"thread_id\" = $1 \
         AND \"ended_at\" IS NULL AND \"closed_at\" IS NULL \
         ORDER BY \"created_at\" ASC, \"kickoff_id\" ASC",
    )
    .bind(thread_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(run_from_row)
        .collect::<Result<Vec<_>, _>>()?)
}

fn view_from_row(row: &PgRow) -> Result<FactoryOpenRunView, sqlx::Error> {
    let run = run_from_row(row)?;
    let end_reason: Option<String> = row.try_get("end_reason")?;
    let ended_at: Option<i64> = row.try_get("ended_at")?;
    let end = match (end_reason, ended_at) {
        (Some(reason), Some(ended_at)) => Some(FactoryOpenRunEnd { reason, ended_at }),
        _ => None,
    };
    Ok(FactoryOpenRunView { run, end })
}

fn run_from_row(row: &PgRow) -> Result<FactoryOpenRun, sqlx::Error> {
    Ok(FactoryOpenRun {
        kickoff_id: row.try_get("kickoff_id")?,
        binding_id: row.try_get("binding_id")?,
        role: row.try_get("role")?,
        started_by: row.try_get("started_by")?,
        org_id: row.try_get("org_id")?,
        factory_project_id: row.try_get("factory_project_id")?,
        work_item_id: row.try_get("work_item_id")?,
        work_item_name: row.try_get("work_item_name")?,
        session_id: row.try_get("session_id")?,
        thread_id: row.try_get("thread_id")?,
        branch: row.try_get("branch")?,
        owner_id: row.try_get("owner_id")?,
        heartbeat_at: row.try_get("heartbeat_at")?,
        started_at: row.try_get("started_at")?,
    })
}
