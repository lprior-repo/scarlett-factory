use std::time::Duration;

use serde_json::Value;
use sqlx::{PgPool, Postgres, Row, Transaction};
use thiserror::Error;

use crate::pg::{
    workflow_full_run::{WorkflowFullRunError, load_list_snapshot},
    workflow_state_reads::{JournalReadBudget, WorkflowStateReadError, begin_read_snapshot},
};

pub const MAX_WORKFLOW_RUN_DETAIL_BYTES: i64 = 8 * 1024 * 1024;
const MAX_READ_TIME: Duration = Duration::from_secs(5);
const SET_STATEMENT_TIMEOUT_SQL: &str = "SELECT set_config('statement_timeout', LEAST(COALESCE(NULLIF(setting::int, 0), 4000), 4000)::text, true) FROM pg_settings WHERE name = 'statement_timeout'";

#[derive(Debug, Error)]
pub enum WorkflowRunDetailError {
    #[error("workflow run detail exceeds the read budget")]
    Budget,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    FullRun(#[from] WorkflowFullRunError),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WorkflowRunDetailTime {
    Instant(i64),
    LocalWallTime(i64),
}

#[derive(Debug, PartialEq)]
pub struct WorkflowRunDetailRow {
    pub resource_id: Option<String>,
    pub created_at: Option<WorkflowRunDetailTime>,
    pub updated_at: Option<WorkflowRunDetailTime>,
    pub snapshot: Value,
}

pub async fn read_v2_workflow_run_detail(
    pool: &PgPool,
    workflow: &str,
    run: &str,
) -> Result<Option<WorkflowRunDetailRow>, WorkflowRunDetailError> {
    read_v2_workflow_run_detail_with_scope(pool, workflow, run, None, None, None).await
}

pub async fn read_v2_workflow_run_detail_scoped(
    pool: &PgPool,
    workflow: &str,
    run: &str,
    resource_id: Option<&str>,
) -> Result<Option<WorkflowRunDetailRow>, WorkflowRunDetailError> {
    read_v2_workflow_run_detail_with_scope(pool, workflow, run, Some(resource_id), None, None).await
}

pub async fn read_v2_workflow_run_detail_project(
    pool: &PgPool,
    workflow: &str,
    run: &str,
    project_id: &str,
    resource_id: Option<&str>,
) -> Result<Option<WorkflowRunDetailRow>, WorkflowRunDetailError> {
    read_v2_workflow_run_detail_with_scope(
        pool,
        workflow,
        run,
        resource_id.map(Some),
        None,
        Some(project_id),
    )
    .await
}

pub async fn read_v2_workflow_run_detail_project_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    workflow: &str,
    run: &str,
    project_id: &str,
    resource_id: Option<&str>,
) -> Result<Option<WorkflowRunDetailRow>, WorkflowRunDetailError> {
    read_v2_workflow_run_detail_in_tx_with_scope(
        tx,
        workflow,
        run,
        resource_id.map(Some),
        None,
        Some(project_id),
    )
    .await
}
pub async fn read_v2_workflow_run_detail_with_header_owner(
    pool: &PgPool,
    workflow: &str,
    run: &str,
    owner_key: &str,
    owner: &str,
) -> Result<Option<WorkflowRunDetailRow>, WorkflowRunDetailError> {
    read_v2_workflow_run_detail_with_scope(
        pool,
        workflow,
        run,
        None,
        Some((owner_key, owner)),
        None,
    )
    .await
}

pub async fn read_v2_workflow_run_detail_with_header_owner_and_resource(
    pool: &PgPool,
    workflow: &str,
    run: &str,
    project_id: &str,
    resource_id: Option<&str>,
    owner_key: &str,
    owner: &str,
) -> Result<Option<WorkflowRunDetailRow>, WorkflowRunDetailError> {
    read_v2_workflow_run_detail_with_scope(
        pool,
        workflow,
        run,
        resource_id.map(Some),
        Some((owner_key, owner)),
        Some(project_id),
    )
    .await
}

async fn read_v2_workflow_run_detail_with_scope(
    pool: &PgPool,
    workflow: &str,
    run: &str,
    resource_scope: Option<Option<&str>>,
    header_owner: Option<(&str, &str)>,
    project_id: Option<&str>,
) -> Result<Option<WorkflowRunDetailRow>, WorkflowRunDetailError> {
    if workflow.is_empty() || run.is_empty() {
        return Ok(None);
    }
    match tokio::time::timeout(MAX_READ_TIME, async {
        let mut tx = begin_read_snapshot(pool).await?;
        sqlx::query(SET_STATEMENT_TIMEOUT_SQL)
            .execute(&mut *tx)
            .await?;
        let row =
            select_v2_run(&mut tx, workflow, run, resource_scope, header_owner, project_id).await?;
        tx.commit().await?;
        Ok::<_, WorkflowRunDetailError>(row)
    })
    .await
    {
        Ok(Err(WorkflowRunDetailError::Database(sqlx::Error::Database(error))))
            if error.code().as_deref() == Some("57014") =>
        {
            Err(WorkflowRunDetailError::Budget)
        }
        Ok(result) => result,
        Err(_) => Err(WorkflowRunDetailError::Budget),
    }
}

pub async fn read_v2_workflow_run_detail_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    workflow: &str,
    run: &str,
) -> Result<Option<WorkflowRunDetailRow>, WorkflowRunDetailError> {
    read_v2_workflow_run_detail_in_tx_with_scope(tx, workflow, run, None, None, None).await
}

pub async fn read_v2_workflow_run_detail_scoped_in_tx(
    tx: &mut Transaction<'_, Postgres>,
    workflow: &str,
    run: &str,
    resource_id: Option<&str>,
) -> Result<Option<WorkflowRunDetailRow>, WorkflowRunDetailError> {
    read_v2_workflow_run_detail_in_tx_with_scope(
        tx,
        workflow,
        run,
        Some(resource_id),
        None,
        None,
    )
    .await
}

async fn read_v2_workflow_run_detail_in_tx_with_scope(
    tx: &mut Transaction<'_, Postgres>,
    workflow: &str,
    run: &str,
    resource_scope: Option<Option<&str>>,
    header_owner: Option<(&str, &str)>,
    project_id: Option<&str>,
) -> Result<Option<WorkflowRunDetailRow>, WorkflowRunDetailError> {
    if workflow.is_empty() || run.is_empty() {
        return Ok(None);
    }
    sqlx::query(SET_STATEMENT_TIMEOUT_SQL)
        .execute(&mut **tx)
        .await?;
    select_v2_run(tx, workflow, run, resource_scope, header_owner, project_id).await
}

async fn select_v2_run(
    tx: &mut Transaction<'_, Postgres>,
    workflow: &str,
    run: &str,
    resource_scope: Option<Option<&str>>,
    header_owner: Option<(&str, &str)>,
    project_id: Option<&str>,
) -> Result<Option<WorkflowRunDetailRow>, WorkflowRunDetailError> {
    let created = time_sql("\"createdAtZ\"", "\"createdAt\"");
    let updated = time_sql("\"updatedAtZ\"", "\"updatedAt\"");
    let sql = format!(
        r#"
        SELECT CASE WHEN octet_length("resourceId") <= $5::bigint THEN "resourceId" END AS "resourceId",
            COALESCE(octet_length("resourceId")::bigint, 0) AS resource_bytes,
            CASE WHEN pg_column_size(header) > ($5::bigint - COALESCE(octet_length("resourceId")::bigint, 0))
                THEN pg_column_size(header)
                ELSE octet_length(header::text) END::bigint AS header_bytes,
            {created} AS created_ms, {updated} AS updated_ms,
            "createdAtZ" IS NULL AS created_local, "updatedAtZ" IS NULL AS updated_local
        FROM public.scarlett_workflow_runs
        WHERE workflow_name = $1 AND run_id = $2
          AND ($3::boolean OR "resourceId" IS NOT DISTINCT FROM $4::text)
          AND ($6::boolean OR COALESCE(header ->> $7, 'local') = $8::text)
          AND ($9::text IS NULL OR project_id = $9::text)
        "#
    );
    let (unscoped, resource_id) =
        resource_scope.map_or((true, None), |resource_id| (false, resource_id));
    let Some(row) = sqlx::query(&sql)
        .bind(workflow)
        .bind(run)
        .bind(unscoped)
        .bind(resource_id)
        .bind(MAX_WORKFLOW_RUN_DETAIL_BYTES)
        .bind(header_owner.is_none())
        .bind(header_owner.map(|(key, _)| key))
        .bind(header_owner.map(|(_, owner)| owner))
        .bind(project_id)
        .fetch_optional(&mut **tx)
        .await?
    else {
        return Ok(None);
    };
    let resource_bytes: i64 = row.try_get("resource_bytes")?;
    let remaining = MAX_WORKFLOW_RUN_DETAIL_BYTES - resource_bytes;
    if remaining <= 0 {
        return Err(WorkflowRunDetailError::Budget);
    }
    let header_bytes: i64 = row.try_get("header_bytes")?;
    if header_bytes > remaining {
        return Err(WorkflowRunDetailError::Budget);
    }
    let snapshot = read_journal(tx, workflow, run, remaining - header_bytes).await?;
    Ok(Some(WorkflowRunDetailRow {
        resource_id: row.try_get("resourceId")?,
        created_at: read_time(row.try_get("created_ms")?, row.try_get("created_local")?),
        updated_at: read_time(row.try_get("updated_ms")?, row.try_get("updated_local")?),
        snapshot,
    }))
}

fn time_sql(zoned: &str, local: &str) -> String {
    let ms =
        format!("floor(COALESCE(extract(epoch FROM {zoned}), extract(epoch FROM {local})) * 1000)");
    format!("CASE WHEN {ms} BETWEEN -8640000000000000 AND 8640000000000000 THEN {ms}::bigint END")
}

fn read_time(ms: Option<i64>, local: bool) -> Option<WorkflowRunDetailTime> {
    ms.map(if local {
        WorkflowRunDetailTime::LocalWallTime
    } else {
        WorkflowRunDetailTime::Instant
    })
}

async fn read_journal(
    tx: &mut Transaction<'_, Postgres>,
    workflow: &str,
    run: &str,
    budget_bytes: i64,
) -> Result<Value, WorkflowRunDetailError> {
    let mut budget = JournalReadBudget::new(1, budget_bytes);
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
