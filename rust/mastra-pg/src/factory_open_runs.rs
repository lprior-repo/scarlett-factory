//! PostgreSQL reads and writes for the Factory open-run ledger.
//!
//! The storage contract is ported from `storage/domains/open-runs/base.js`:
//! imported kickoff ids count as known, closed rows remain addressable by `get`,
//! and thread listings include ended rows until they are closed.

use std::collections::HashSet;

use serde::Serialize;
use sqlx::{PgConnection, PgPool, Row, postgres::PgRow};

#[derive(Debug, thiserror::Error)]
pub enum FactoryOpenRunsError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

const FACTORY_RUN_END_RETENTION_MS: i64 = 86_400_000;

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

/// Inserts a run using `created_at_ms` as the JavaScript `new Date()` epoch-ms timestamp.
/// Returns `false` only when the kickoff id already exists.
pub async fn open(
    pool: &PgPool,
    run: &FactoryOpenRun,
    created_at_ms: i64,
) -> Result<bool, FactoryOpenRunsError> {
    let mut connection = pool.acquire().await?;
    match insert_run(&mut connection, run, created_at_ms).await {
        Ok(()) => Ok(true),
        Err(error) if is_unique_violation(&error) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// Renews the matching owner only while the run has no recorded end.
pub async fn heartbeat(
    pool: &PgPool,
    kickoff_id: &str,
    owner_id: &str,
    at: i64,
) -> Result<bool, FactoryOpenRunsError> {
    let result = sqlx::query(
        "UPDATE \"factory_open_runs\" SET \"heartbeat_at\" = $3 \
         WHERE \"kickoff_id\" = $1 AND \"owner_id\" = $2 AND \"ended_at\" IS NULL",
    )
    .bind(kickoff_id)
    .bind(owner_id)
    .bind(at)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Records the first end, only while the row is not ended or closed.
pub async fn end(
    pool: &PgPool,
    kickoff_id: &str,
    reason: &str,
    ended_at: i64,
) -> Result<bool, FactoryOpenRunsError> {
    let result = sqlx::query(
        "UPDATE \"factory_open_runs\" SET \"end_reason\" = $2, \"ended_at\" = $3 \
         WHERE \"kickoff_id\" = $1 AND \"ended_at\" IS NULL AND \"closed_at\" IS NULL",
    )
    .bind(kickoff_id)
    .bind(reason)
    .bind(ended_at)
    .execute(pool)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Closes one row, then separately prunes its thread's closed rows at the strict retention cutoff.
///
/// These statements intentionally use the pool without an explicit transaction, matching the
/// storage domain's update, thread read, and per-row deletes as separate operations.
pub async fn close(
    pool: &PgPool,
    run: &FactoryOpenRun,
    at: i64,
) -> Result<(), FactoryOpenRunsError> {
    sqlx::query(
        "UPDATE \"factory_open_runs\" SET \"closed_at\" = $2 \
         WHERE \"kickoff_id\" = $1 AND \"closed_at\" IS NULL",
    )
    .bind(&run.kickoff_id)
    .bind(at)
    .execute(pool)
    .await?;

    let rows = sqlx::query(
        "SELECT \"kickoff_id\", \"closed_at\" FROM \"factory_open_runs\" WHERE \"thread_id\" = $1",
    )
    .bind(&run.thread_id)
    .fetch_all(pool)
    .await?;
    for row in &rows {
        let closed_at = row.try_get::<Option<i64>, _>("closed_at")?;
        let Some(closed_at) = closed_at else {
            continue;
        };
        if i128::from(at) - i128::from(closed_at) < i128::from(FACTORY_RUN_END_RETENTION_MS) {
            continue;
        }
        let kickoff_id: String = row.try_get("kickoff_id")?;
        sqlx::query(
            "DELETE FROM \"factory_open_runs\" WHERE \"kickoff_id\" = $1 AND \"closed_at\" = $2",
        )
        .bind(kickoff_id)
        .bind(closed_at)
        .execute(pool)
        .await?;
    }
    Ok(())
}

pub async fn take_over(
    pool: &PgPool,
    lost: &[FactoryOpenRun],
    resume: &FactoryOpenRun,
    at: i64,
) -> Result<bool, FactoryOpenRunsError> {
    let mut transaction = pool.begin().await?;
    for run in lost {
        let update = sqlx::query(
            "UPDATE \"factory_open_runs\" \
             SET \"end_reason\" = 'aborted', \"ended_at\" = $4 \
             WHERE \"kickoff_id\" = $1 \
               AND \"owner_id\" IS NOT DISTINCT FROM $2 \
               AND \"heartbeat_at\" IS NOT DISTINCT FROM $3 \
               AND \"ended_at\" IS NULL AND \"closed_at\" IS NULL",
        )
        .bind(&run.kickoff_id)
        .bind(run.owner_id.as_deref())
        .bind(run.heartbeat_at)
        .bind(at)
        .execute(&mut *transaction)
        .await;

        match update {
            Ok(result) if result.rows_affected() == 1 => {}
            Ok(_) => {
                transaction.rollback().await?;
                return Ok(false);
            }
            Err(error) => {
                transaction.rollback().await?;
                return if is_unique_violation(&error) {
                    Ok(false)
                } else {
                    Err(error.into())
                };
            }
        }
    }

    match insert_run(&mut transaction, resume, at).await {
        Ok(()) => {
            transaction.commit().await?;
            Ok(true)
        }
        Err(error) if is_unique_violation(&error) => {
            transaction.rollback().await?;
            Ok(false)
        }
        Err(error) => {
            transaction.rollback().await?;
            Err(error.into())
        }
    }
}

pub async fn import_legacy(
    pool: &PgPool,
    thread_id: &str,
    runs: &[FactoryOpenRun],
    now: i64,
) -> Result<(), FactoryOpenRunsError> {
    let candidates = runs
        .iter()
        .filter(|run| run.thread_id == thread_id && run.heartbeat_at.is_none_or(|at| at <= now));
    let kickoff_ids: Vec<&str> = candidates
        .clone()
        .map(|run| run.kickoff_id.as_str())
        .collect();
    if kickoff_ids.is_empty() {
        return Ok(());
    }

    let copied_ids: Vec<String> = sqlx::query_scalar(
        "SELECT \"kickoff_id\" FROM \"factory_open_run_imports\" \
         WHERE \"kickoff_id\" = ANY($1)",
    )
    .bind(&kickoff_ids)
    .fetch_all(pool)
    .await?;
    let copied: HashSet<String> = copied_ids.into_iter().collect();

    for run in candidates {
        if copied.contains(&run.kickoff_id) {
            continue;
        }

        let mut transaction = pool.begin().await?;
        match import_candidate(&mut transaction, run, now).await {
            Ok(()) => transaction.commit().await?,
            Err(error) => {
                transaction.rollback().await?;
                if !is_unique_violation(&error) {
                    return Err(error.into());
                }
            }
        }
    }
    Ok(())
}

async fn insert_run(
    connection: &mut PgConnection,
    run: &FactoryOpenRun,
    created_at_ms: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO \"factory_open_runs\" \
         (\"kickoff_id\", \"binding_id\", \"role\", \"started_by\", \"org_id\", \
          \"factory_project_id\", \"work_item_id\", \"work_item_name\", \"session_id\", \
          \"thread_id\", \"branch\", \"owner_id\", \"heartbeat_at\", \"started_at\", \
          \"end_reason\", \"ended_at\", \"closed_at\", \"created_at\") \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, \
                 NULL, NULL, NULL, to_timestamp($15::float8 / 1000::float8))",
    )
    .bind(&run.kickoff_id)
    .bind(&run.binding_id)
    .bind(&run.role)
    .bind(&run.started_by)
    .bind(&run.org_id)
    .bind(&run.factory_project_id)
    .bind(&run.work_item_id)
    .bind(run.work_item_name.as_deref())
    .bind(&run.session_id)
    .bind(&run.thread_id)
    .bind(&run.branch)
    .bind(run.owner_id.as_deref())
    .bind(run.heartbeat_at)
    .bind(run.started_at)
    .bind(created_at_ms as f64)
    .execute(connection)
    .await?;
    Ok(())
}

async fn import_candidate(
    connection: &mut PgConnection,
    run: &FactoryOpenRun,
    now: i64,
) -> Result<(), sqlx::Error> {
    let copied =
        sqlx::query("SELECT 1 FROM \"factory_open_run_imports\" WHERE \"kickoff_id\" = $1")
            .bind(&run.kickoff_id)
            .fetch_optional(&mut *connection)
            .await?;
    if copied.is_some() {
        return Ok(());
    }

    sqlx::query(
        "INSERT INTO \"factory_open_run_imports\" (\"kickoff_id\", \"imported_at\") \
         VALUES ($1, to_timestamp($2::float8 / 1000::float8))",
    )
    .bind(&run.kickoff_id)
    .bind(now as f64)
    .execute(&mut *connection)
    .await?;

    let existing_run = sqlx::query("SELECT 1 FROM \"factory_open_runs\" WHERE \"kickoff_id\" = $1")
        .bind(&run.kickoff_id)
        .fetch_optional(&mut *connection)
        .await?;
    if existing_run.is_none() {
        insert_run(connection, run, now).await?;
    }
    Ok(())
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    matches!(
        error,
        sqlx::Error::Database(database) if database.code().as_deref() == Some("23505")
    )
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
