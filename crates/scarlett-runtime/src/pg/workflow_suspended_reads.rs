use std::time::Duration;

use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Row, Transaction, types::Json};
use thiserror::Error;
use uuid::Uuid;

use super::{
    ALL_STEP_ENTRIES, EntryRow, WorkflowStepReadError, decode_step_entries, materialize_steps,
};
use crate::pg::{
    workflow_full_run::{WorkflowFullRunError, load_list_snapshot},
    workflow_state_reads::{JournalReadBudget, WorkflowStateReadError, begin_read_snapshot},
};

const MAX_ROWS: i64 = 500;
const MAX_CANDIDATES: i64 = MAX_ROWS + 1;
const MAX_BYTES: i64 = 8 * 1024 * 1024;
const MAX_STEP_ENTRIES: i64 = 16_384;
const MAX_READ_TIME: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Default)]
pub enum SuspendedResource<'a> {
    #[default]
    Any,
    Exact(&'a str),
    ExactOrMissing(&'a str),
}

#[derive(Clone, Copy, Default)]
pub struct SuspendedWorkflowFilter<'a> {
    pub workflow_names: &'a [&'a str],
    pub run_id: Option<&'a str>,
    pub thread_id: Option<&'a str>,
    pub resource: SuspendedResource<'a>,
    pub from_us: Option<i64>,
    pub to_us: Option<i64>,
    pub org_id: Option<&'a str>,
    pub project_id: Option<Uuid>,
}

#[derive(Debug, Error)]
pub enum SuspendedWorkflowReadError {
    #[error("suspended workflow read exceeds the read budget")]
    Budget,
    #[error("invalid suspended workflow timestamp")]
    Timestamp,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Steps(#[from] WorkflowStepReadError),
    #[error(transparent)]
    FullRun(#[from] WorkflowFullRunError),
}

pub struct SuspendedWorkflowRow {
    pub workflow_name: String,
    pub run_id: String,
    pub resource_id: Option<String>,
    pub thread_id: String,
    pub updated_at_ms: Option<i64>,
    pub snapshot: Value,
}

#[derive(Clone, Copy)]
enum Projection {
    Metadata,
    Snapshot,
}

impl Projection {
    fn candidate_sql(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Metadata => (
                "COALESCE(\"createdAtZ\", \"createdAt\" AT TIME ZONE 'UTC')",
                "header -> 'resumeLabels'",
                "projected.metadata",
            ),
            Self::Snapshot => ("\"createdAt\"", "header", "NULL::jsonb"),
        }
    }
}

const CANDIDATE_FILTER: &str = r#"
FROM public.scarlett_workflow_runs
WHERE workflow_name = ANY($1::text[]) AND status = 'suspended'
  AND NULLIF("threadId", '') IS NOT NULL
  AND ($2::text IS NULL OR run_id = $2)
  AND ($3::text IS NULL OR "threadId" = $3)
  AND ($4::text IS NULL OR "resourceId" = $4 OR ($5 AND "resourceId" IS NULL))
  AND ($6::bigint IS NULL OR extract(epoch FROM COALESCE("createdAtZ", "createdAt" AT TIME ZONE 'UTC')) * 1000000 >= $6)
  AND ($7::bigint IS NULL OR extract(epoch FROM COALESCE("createdAtZ", "createdAt" AT TIME ZONE 'UTC')) * 1000000 <= $7)
  AND ($10::text IS NULL OR EXISTS (
      SELECT 1 FROM public.scarlett_threads t
      WHERE t.id = "threadId" AND t.org_id = $10 AND t.project_id = $11))
"#;

fn candidate_sql(projection: Projection) -> String {
    let (order_time, metadata, wire_metadata) = projection.candidate_sql();
    format!(
        r#"
        WITH picked AS MATERIALIZED (
            SELECT workflow_name, run_id, "resourceId", "threadId", {order_time} AS created,
                array_position($1, workflow_name) AS workflow_order,
                COALESCE("updatedAtZ", "updatedAt" AT TIME ZONE 'UTC') AS updated
            {CANDIDATE_FILTER}
            ORDER BY workflow_order, created DESC, run_id LIMIT $8::bigint
        ), picked_count AS MATERIALIZED (
            SELECT count(*) AS rows FROM picked
        ), projected AS MATERIALIZED (
            SELECT picked.*, {metadata} AS metadata
            FROM picked JOIN public.scarlett_workflow_runs r USING (workflow_name, run_id)
            WHERE (SELECT rows FROM picked_count) < $8
        ), sized AS MATERIALIZED (
            SELECT COALESCE(sum(octet_length(workflow_name)::bigint + octet_length(run_id)
                     + COALESCE(octet_length("resourceId"), 0)
                     + octet_length("threadId")
                     + COALESCE(CASE WHEN pg_column_size(metadata) > $9::bigint THEN pg_column_size(metadata)
                                     ELSE octet_length(metadata::text) END, 0)), 0)::bigint AS bytes
            FROM projected
        )
        SELECT projected.workflow_name, projected.run_id, projected."resourceId", projected."threadId", {wire_metadata} AS metadata,
               CASE WHEN isfinite(updated) THEN floor(extract(epoch FROM updated) * 1000)::bigint END AS updated_ms,
               sized.bytes, picked_count.rows
        FROM sized CROSS JOIN picked_count LEFT JOIN projected ON sized.bytes <= $9
        ORDER BY projected.workflow_order, projected.created DESC, projected.run_id
    "#
    )
}

async fn candidates(
    tx: &mut Transaction<'_, Postgres>,
    filter: SuspendedWorkflowFilter<'_>,
    projection: Projection,
) -> Result<(Vec<SuspendedWorkflowRow>, i64), SuspendedWorkflowReadError> {
    let (resource, allow_missing) = match filter.resource {
        SuspendedResource::Any => (None, false),
        SuspendedResource::Exact(id) => (Some(id), false),
        SuspendedResource::ExactOrMissing(id) => (Some(id), true),
    };
    let sql = candidate_sql(projection);
    let records = sqlx::query(&sql)
        .bind(filter.workflow_names)
        .bind(filter.run_id)
        .bind(filter.thread_id)
        .bind(resource)
        .bind(allow_missing)
        .bind(filter.from_us)
        .bind(filter.to_us)
        .bind(MAX_CANDIDATES)
        .bind(MAX_BYTES)
        .bind(filter.org_id)
        .bind(filter.project_id)
        .fetch_all(&mut **tx)
        .await?;
    let first = records.first().ok_or(sqlx::Error::RowNotFound)?;
    let bytes = first.try_get::<i64, _>("bytes")?;
    let count = first.try_get::<i64, _>("rows")?;
    if count > MAX_ROWS || bytes > MAX_BYTES {
        return Err(SuspendedWorkflowReadError::Budget);
    }
    if count == 0 {
        return Ok((Vec::new(), bytes));
    }
    let rows = records
        .iter()
        .map(decode_candidate)
        .collect::<Result<_, _>>()?;
    Ok((rows, bytes))
}

fn decode_candidate(row: &sqlx::postgres::PgRow) -> Result<SuspendedWorkflowRow, sqlx::Error> {
    let mut snapshot = json!({"status": "suspended"});
    if let Some(labels) = row.try_get::<Option<Value>, _>("metadata")? {
        snapshot["resumeLabels"] = labels;
    }
    Ok(SuspendedWorkflowRow {
        workflow_name: row.try_get("workflow_name")?,
        run_id: row.try_get("run_id")?,
        resource_id: row.try_get("resourceId")?,
        thread_id: row.try_get("threadId")?,
        updated_at_ms: row.try_get("updated_ms")?,
        snapshot,
    })
}

struct StepBudget {
    entries: i64,
    bytes: i64,
}

impl StepBudget {
    async fn admit(
        &mut self,
        tx: &mut Transaction<'_, Postgres>,
        workflow: &str,
        run: &str,
    ) -> Result<(), SuspendedWorkflowReadError> {
        let (entries, bytes): (i64, i64) = sqlx::query_as(r#"
            WITH ids AS MATERIALIZED (
                SELECT seq FROM public.scarlett_workflow_run_entries
                WHERE (workflow_name, run_id) = ($1, $2) AND kind IN ('step', 'step-patch')
                LIMIT ($3::bigint + 1)
            )
            SELECT count(*), COALESCE(sum(COALESCE(octet_length(e.step_id), 0)::bigint +
                    COALESCE(CASE WHEN pg_column_size(e.payload) > $4::bigint THEN pg_column_size(e.payload)
                                  ELSE octet_length(e.payload::text) END, 0)), 0)::bigint
            FROM ids JOIN public.scarlett_workflow_run_entries e
                ON (e.workflow_name, e.run_id, e.seq) = ($1, $2, ids.seq)
        "#)
        .bind(workflow).bind(run).bind(self.entries).bind(self.bytes)
        .fetch_one(&mut **tx).await?;
        if entries > self.entries || bytes > self.bytes {
            return Err(SuspendedWorkflowReadError::Budget);
        }
        self.entries -= entries;
        self.bytes -= bytes;
        Ok(())
    }
}

pub async fn load_suspended_workflow_metadata(
    pool: &PgPool,
    filter: SuspendedWorkflowFilter<'_>,
) -> Result<Vec<SuspendedWorkflowRow>, SuspendedWorkflowReadError> {
    read(pool, filter, Projection::Metadata).await
}

pub(crate) async fn load_suspended_workflow_snapshots(
    pool: &PgPool,
    filter: SuspendedWorkflowFilter<'_>,
) -> Result<Vec<SuspendedWorkflowRow>, SuspendedWorkflowReadError> {
    read(pool, filter, Projection::Snapshot).await
}

async fn read(
    pool: &PgPool,
    filter: SuspendedWorkflowFilter<'_>,
    projection: Projection,
) -> Result<Vec<SuspendedWorkflowRow>, SuspendedWorkflowReadError> {
    match tokio::time::timeout(MAX_READ_TIME, read_snapshot(pool, filter, projection)).await {
        Ok(Err(error)) if is_read_budget_error(&error) => Err(SuspendedWorkflowReadError::Budget),
        Ok(result) => result,
        Err(_) => Err(SuspendedWorkflowReadError::Budget),
    }
}

fn is_read_budget_error(error: &SuspendedWorkflowReadError) -> bool {
    match error {
        SuspendedWorkflowReadError::Database(sqlx::Error::Database(error)) => {
            error.code().as_deref() == Some("57014")
        }
        SuspendedWorkflowReadError::Steps(WorkflowStepReadError::Database(
            sqlx::Error::Database(error),
        )) => error.code().as_deref() == Some("57014"),
        SuspendedWorkflowReadError::Steps(WorkflowStepReadError::Database(_)) => false,
        SuspendedWorkflowReadError::FullRun(WorkflowFullRunError::Database(
            sqlx::Error::Database(error),
        )) => error.code().as_deref() == Some("57014"),
        SuspendedWorkflowReadError::FullRun(WorkflowFullRunError::Database(_)) => false,
        SuspendedWorkflowReadError::FullRun(WorkflowFullRunError::StateRead(
            WorkflowStateReadError::Database(sqlx::Error::Database(error)),
        )) => error.code().as_deref() == Some("57014"),
        SuspendedWorkflowReadError::FullRun(WorkflowFullRunError::StateRead(
            WorkflowStateReadError::Database(_),
        )) => false,
        SuspendedWorkflowReadError::FullRun(WorkflowFullRunError::StateRead(
            WorkflowStateReadError::Budget,
        )) => true,
        _ => false,
    }
}

async fn read_snapshot(
    pool: &PgPool,
    filter: SuspendedWorkflowFilter<'_>,
    projection: Projection,
) -> Result<Vec<SuspendedWorkflowRow>, SuspendedWorkflowReadError> {
    let mut tx = begin_read_snapshot(pool).await?;
    sqlx::query("SELECT set_config('statement_timeout', LEAST(COALESCE(NULLIF(setting::int, 0), 4000), 4000)::text, true) FROM pg_settings WHERE name = 'statement_timeout'")
        .execute(&mut *tx)
        .await?;
    let (mut rows, bytes) = candidates(&mut tx, filter, projection).await?;
    match projection {
        Projection::Snapshot => {
            let mut budget = JournalReadBudget::new(MAX_ROWS, MAX_BYTES - bytes);
            for row in &mut rows {
                row.snapshot = read_full(&mut tx, row, &mut budget).await?;
            }
        }
        Projection::Metadata => {
            let sql = format!(
                "SELECT {ALL_STEP_ENTRIES} FROM public.scarlett_workflow_runs r \
                 WHERE (r.workflow_name, r.run_id) = ($1, $2)"
            );
            let mut budget = StepBudget {
                entries: MAX_STEP_ENTRIES,
                bytes: MAX_BYTES - bytes,
            };
            for row in &mut rows {
                read_steps(&mut tx, &sql, row, &mut budget).await?;
            }
        }
    }
    tx.commit().await?;
    Ok(rows)
}

async fn read_full(
    tx: &mut Transaction<'_, Postgres>,
    row: &SuspendedWorkflowRow,
    budget: &mut JournalReadBudget,
) -> Result<Value, SuspendedWorkflowReadError> {
    match load_list_snapshot(tx, &row.workflow_name, &row.run_id, budget).await {
        Ok(Some(snapshot)) => Ok(snapshot),
        Ok(None) => Err(sqlx::Error::RowNotFound.into()),
        Err(WorkflowFullRunError::StateRead(WorkflowStateReadError::Budget)) => {
            Err(SuspendedWorkflowReadError::Budget)
        }
        Err(error) => Err(error.into()),
    }
}

async fn read_steps(
    tx: &mut Transaction<'_, Postgres>,
    sql: &str,
    row: &mut SuspendedWorkflowRow,
    budget: &mut StepBudget,
) -> Result<(), SuspendedWorkflowReadError> {
    budget.admit(tx, &row.workflow_name, &row.run_id).await?;
    let Json(entries): Json<Vec<EntryRow>> = sqlx::query_scalar(sql)
        .bind(&row.workflow_name)
        .bind(&row.run_id)
        .fetch_one(&mut **tx)
        .await?;
    let (journal, absent) = decode_step_entries(entries)?;
    JournalReadBudget::check_paths(&journal).map_err(|_| SuspendedWorkflowReadError::Budget)?;
    row.snapshot["context"] = Value::Object(materialize_steps(&journal, &absent)?);
    Ok(())
}
