use std::time::Duration;

use serde_json::Value;
use sqlx::{PgPool, Postgres, Row, Transaction};
use thiserror::Error;

use super::legacy_columns;
use crate::{
    workflow_full_run::{WorkflowFullRunError, load_list_snapshot},
    workflow_legacy_snapshot::decode_snapshot,
    workflow_state_reads::{JournalReadBudget, WorkflowStateReadError, begin_read_snapshot},
};

pub const MAX_WORKFLOW_RUN_DETAIL_BYTES: i64 = 8 * 1024 * 1024;
const MAX_READ_TIME: Duration = Duration::from_secs(5);

#[derive(Debug, Error)]
pub enum WorkflowRunDetailError {
    #[error("workflow run detail exceeds the read budget")]
    Budget,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    FullRun(#[from] WorkflowFullRunError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

#[derive(Clone, Copy)]
pub enum WorkflowRunDetailTime {
    Instant(i64),
    LocalWallTime(i64),
}

pub struct WorkflowRunDetailRow {
    pub resource_id: Option<String>,
    pub created_at: Option<WorkflowRunDetailTime>,
    pub updated_at: Option<WorkflowRunDetailTime>,
    pub snapshot: Value,
    pub journal: bool,
}

pub async fn read_workflow_run_detail(
    pool: &PgPool,
    workflow: &str,
    run: &str,
) -> Result<Option<WorkflowRunDetailRow>, WorkflowRunDetailError> {
    if workflow.is_empty() || run.is_empty() {
        return Ok(None);
    }
    match tokio::time::timeout(MAX_READ_TIME, read_snapshot(pool, workflow, run)).await {
        Ok(Err(WorkflowRunDetailError::Database(sqlx::Error::Database(error))))
            if error.code().as_deref() == Some("57014") =>
        {
            Err(WorkflowRunDetailError::Budget)
        }
        Ok(result) => result,
        Err(_) => Err(WorkflowRunDetailError::Budget),
    }
}

async fn read_snapshot(
    pool: &PgPool,
    workflow: &str,
    run: &str,
) -> Result<Option<WorkflowRunDetailRow>, WorkflowRunDetailError> {
    let mut tx = begin_read_snapshot(pool).await?;
    sqlx::query("SELECT set_config('statement_timeout', LEAST(COALESCE(NULLIF(setting::int, 0), 4000), 4000)::text, true) FROM pg_settings WHERE name = 'statement_timeout'")
        .execute(&mut *tx)
        .await?;
    let row = select_run(&mut tx, workflow, run).await?;
    tx.commit().await?;
    Ok(row)
}

async fn select_run(
    tx: &mut Transaction<'_, Postgres>,
    workflow: &str,
    run: &str,
) -> Result<Option<WorkflowRunDetailRow>, WorkflowRunDetailError> {
    let (resource, created_z, updated_z) = legacy_columns(tx, "public").await?;
    let resource = optional_column(resource, "\"resourceId\"", "NULL::text");
    let created_z = optional_column(created_z, "\"createdAtZ\"", "NULL::timestamptz");
    let updated_z = optional_column(updated_z, "\"updatedAtZ\"", "NULL::timestamptz");
    let created = time_sql("\"createdAtZ\"", "\"createdAt\"");
    let updated = time_sql("\"updatedAtZ\"", "\"updatedAt\"");
    let sql = format!(
        r#"
        WITH candidate AS MATERIALIZED (
            SELECT {resource} AS "resourceId", "createdAt", {created_z} AS "createdAtZ",
                "updatedAt", {updated_z} AS "updatedAtZ", false AS journal
            FROM public.mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2
            UNION ALL
            SELECT "resourceId", "createdAt", "createdAtZ", "updatedAt", "updatedAtZ", true
            FROM public.mastra_workflow_runs WHERE workflow_name = $1 AND run_id = $2
            ORDER BY "createdAt" DESC, journal LIMIT 1
        )
        SELECT CASE WHEN octet_length("resourceId") <= $3::bigint THEN "resourceId" END AS "resourceId",
            COALESCE(octet_length("resourceId")::bigint, 0) AS resource_bytes,
            journal, {created} AS created_ms, {updated} AS updated_ms,
            "createdAtZ" IS NULL AS created_local, "updatedAtZ" IS NULL AS updated_local
        FROM candidate
        "#
    );
    let Some(row) = sqlx::query(&sql)
        .bind(workflow)
        .bind(run)
        .bind(MAX_WORKFLOW_RUN_DETAIL_BYTES)
        .fetch_optional(&mut **tx)
        .await?
    else {
        return Ok(None);
    };
    let resource_bytes: i64 = row.try_get("resource_bytes")?;
    let remaining = (MAX_WORKFLOW_RUN_DETAIL_BYTES - resource_bytes).max(0);
    if remaining == 0 {
        return Err(WorkflowRunDetailError::Budget);
    }
    let journal = row.try_get("journal")?;
    let snapshot = if journal {
        read_journal(tx, workflow, run, remaining).await?
    } else {
        read_legacy(tx, workflow, run, remaining).await?
    };
    Ok(Some(WorkflowRunDetailRow {
        resource_id: row.try_get("resourceId")?,
        created_at: read_time(row.try_get("created_ms")?, row.try_get("created_local")?),
        updated_at: read_time(row.try_get("updated_ms")?, row.try_get("updated_local")?),
        snapshot,
        journal,
    }))
}

fn optional_column(present: bool, column: &'static str, absent: &'static str) -> &'static str {
    if present { column } else { absent }
}

fn time_sql(zoned: &str, local: &str) -> String {
    let ms = format!(
        "floor(COALESCE(extract(epoch FROM {zoned}), extract(epoch FROM {local})) * 1000)"
    );
    format!("CASE WHEN {ms} BETWEEN -8640000000000000 AND 8640000000000000 THEN {ms}::bigint END")
}

fn read_time(ms: Option<i64>, local: bool) -> Option<WorkflowRunDetailTime> {
    ms.map(if local {
        WorkflowRunDetailTime::LocalWallTime
    } else {
        WorkflowRunDetailTime::Instant
    })
}

async fn read_legacy(
    tx: &mut Transaction<'_, Postgres>,
    workflow: &str,
    run: &str,
    remaining: i64,
) -> Result<Value, WorkflowRunDetailError> {
    let (over_budget, snapshot): (Option<bool>, Option<String>) = sqlx::query_as(
        r#"
        WITH size AS MATERIALIZED (
            SELECT CASE WHEN pg_column_size(snapshot) > $3::bigint THEN true
                ELSE octet_length(snapshot::text) > $3::bigint END AS oversized
            FROM public.mastra_workflow_snapshot WHERE workflow_name = $1 AND run_id = $2
        )
        SELECT size.oversized, CASE WHEN NOT size.oversized THEN legacy.snapshot::text END
        FROM size CROSS JOIN public.mastra_workflow_snapshot legacy
        WHERE legacy.workflow_name = $1 AND legacy.run_id = $2
        "#,
    )
    .bind(workflow)
    .bind(run)
    .bind(remaining)
    .fetch_one(&mut **tx)
    .await?;
    if over_budget == Some(true) {
        return Err(WorkflowRunDetailError::Budget);
    }
    let Some(snapshot) = snapshot else {
        return Ok(Value::Null);
    };
    match decode_snapshot(&snapshot)? {
        Value::String(encoded) => Ok(decode_snapshot(&encoded)?),
        value => Ok(value),
    }
}

async fn read_journal(
    tx: &mut Transaction<'_, Postgres>,
    workflow: &str,
    run: &str,
    remaining: i64,
) -> Result<Value, WorkflowRunDetailError> {
    let header_bytes: i64 = sqlx::query_scalar(
        r#"
        SELECT CASE WHEN pg_column_size(header) > $3::bigint THEN pg_column_size(header)
            ELSE octet_length(header::text) END::bigint
        FROM public.mastra_workflow_runs WHERE workflow_name = $1 AND run_id = $2
        "#,
    )
    .bind(workflow)
    .bind(run)
    .bind(remaining)
    .fetch_one(&mut **tx)
    .await?;
    if header_bytes > remaining {
        return Err(WorkflowRunDetailError::Budget);
    }
    let mut budget = JournalReadBudget::new(1, remaining - header_bytes);
    match load_list_snapshot(tx, workflow, run, &mut budget).await {
        Ok(Some(run)) => Ok(run),
        Ok(None) => Err(sqlx::Error::RowNotFound.into()),
        Err(WorkflowFullRunError::StateRead(WorkflowStateReadError::Budget)) => {
            Err(WorkflowRunDetailError::Budget)
        }
        Err(
            WorkflowFullRunError::Database(error)
            | WorkflowFullRunError::StateRead(WorkflowStateReadError::Database(error)),
        ) => Err(error.into()),
        Err(error) => Err(error.into()),
    }
}
