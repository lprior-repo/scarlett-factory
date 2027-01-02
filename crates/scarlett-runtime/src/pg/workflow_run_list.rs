use std::time::Duration;

use serde_json::Value;
use sqlx::{PgPool, Postgres, Row, Transaction, postgres::PgRow};
use thiserror::Error;

use super::{DateBound, ORDER, RunScope, SummaryFields, V2ListPlan, summary_projection};
use crate::pg::{
    workflow_full_run::{WorkflowFullRunError, load_list_snapshot},
    workflow_state_reads::{JournalReadBudget, WorkflowStateReadError, begin_read_snapshot},
};

const MAX_ROWS: i64 = 500;
const MAX_BYTES: i64 = 8 * 1024 * 1024;
const MAX_READ_TIME: Duration = Duration::from_secs(5);

pub struct PublicWorkflowRunFilter<'a> {
    pub workflow_name: &'a str,
    pub project_id: &'a str,
    pub from_ms: Option<i64>,
    pub to_ms: Option<i64>,
    pub resource_id: Option<&'a str>,
    pub status: Option<&'a str>,
    pub summary: bool,
    pub pagination: Option<(i64, i64)>,
}

pub struct WorkflowRunListRow {
    pub workflow_name: String,
    pub run_id: String,
    pub snapshot: Value,
    pub resource_id: Option<String>,
    pub created_at: Option<WorkflowRunListTime>,
    pub updated_at: Option<WorkflowRunListTime>,
    pub storage_version: Option<u8>,
}

pub struct WorkflowRunListTime {
    pub ms: i64,
    pub zoned: bool,
}

impl WorkflowRunListTime {
    fn from_row(row: &PgRow, ms: &str, zoned: &str) -> Result<Option<Self>, sqlx::Error> {
        let Some(ms) = row.try_get::<Option<i64>, _>(ms)? else {
            return Ok(None);
        };
        Ok(Some(Self {
            ms,
            zoned: row.try_get(zoned)?,
        }))
    }
}

pub struct WorkflowRunListPage {
    pub runs: Vec<WorkflowRunListRow>,
    pub total: i64,
}

#[derive(Debug, Error)]
pub enum WorkflowRunListError {
    #[error("invalid workflow run list scope or pagination")]
    InvalidArgument,
    #[error("workflow run list exceeds the read budget")]
    Budget,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    FullRun(#[from] WorkflowFullRunError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

fn date_output(zoned: &str, naive: &str) -> String {
    let epoch =
        format!("floor(COALESCE(extract(epoch FROM {zoned}), extract(epoch FROM {naive})) * 1000)");
    format!("CASE WHEN COALESCE(isfinite({zoned}), isfinite({naive})) THEN {epoch}::bigint END")
}

async fn read_admitted_rows(
    tx: &mut Transaction<'_, Postgres>,
    plan: &V2ListPlan<'_>,
    pagination: Option<(i64, i64)>,
    summary: bool,
) -> Result<Vec<PgRow>, sqlx::Error> {
    let (limit, offset) = pagination.map_or((MAX_ROWS + 1, 0), |(limit, offset)| {
        (limit.min(MAX_ROWS + 1), offset)
    });
    let mut query = plan.page_query(Some((limit, offset)));
    let runs_table = plan.run_join_target();
    let (projection, payload_bytes) = if summary {
        let projection = summary_projection(SummaryFields::Public);
        let payload_bytes = format!("octet_length(({projection})::text)::bigint");
        (projection, payload_bytes)
    } else {
        let payload_bytes = format!(
            r#"CASE WHEN pg_column_size(r.header) > {MAX_BYTES}
                THEN pg_column_size(r.header)::bigint ELSE octet_length(r.header::text)::bigint END
                + octet_length(r."runToken")"#
        );
        ("NULL::jsonb".to_owned(), payload_bytes)
    };
    let created = date_output(r#"r."createdAtZ""#, r#"p."createdAt""#);
    let updated = date_output(r#"r."updatedAtZ""#, r#"r."updatedAt""#);
    query.push(format!(
        r#", page_count AS MATERIALIZED (
            SELECT count(*) AS run_count FROM page
        ), measurable AS MATERIALIZED (
            SELECT * FROM page WHERE (SELECT run_count FROM page_count) <= {MAX_ROWS}
        ), page_bytes AS MATERIALIZED (
            SELECT COALESCE(sum({payload_bytes} + octet_length(p.workflow_name) + octet_length(p.run_id)
                + COALESCE(octet_length(r."resourceId"), 0)), 0)::bigint AS scanned_bytes
            FROM measurable p JOIN {runs_table}
        ), admitted AS MATERIALIZED (
            SELECT * FROM measurable WHERE (SELECT scanned_bytes FROM page_bytes) <= {MAX_BYTES}
        )
        SELECT p.workflow_name, p.run_id, {projection} AS snapshot, r."resourceId" AS resource_id,
            {created} AS created_ms, {updated} AS updated_ms,
            r."createdAtZ" IS NOT NULL AS created_zoned, r."updatedAtZ" IS NOT NULL AS updated_zoned,
            c.run_count, b.scanned_bytes
        FROM page_count c CROSS JOIN page_bytes b LEFT JOIN admitted p ON true LEFT JOIN {runs_table}
        ORDER BY {ORDER}
        "#
    ));
    query.build().fetch_all(&mut **tx).await
}

async fn detail_snapshot(
    tx: &mut Transaction<'_, Postgres>,
    workflow_name: &str,
    run_id: &str,
    budget: &mut JournalReadBudget,
) -> Result<Value, WorkflowRunListError> {
    match load_list_snapshot(tx, workflow_name, run_id, budget).await {
        Ok(Some(snapshot)) => Ok(snapshot),
        Ok(None) => Err(sqlx::Error::RowNotFound.into()),
        Err(WorkflowFullRunError::StateRead(WorkflowStateReadError::Budget)) => {
            Err(WorkflowRunListError::Budget)
        }
        Err(error) => Err(error.into()),
    }
}

async fn materialize_page(
    tx: &mut Transaction<'_, Postgres>,
    rows: Vec<PgRow>,
    summary: bool,
    remaining: i64,
) -> Result<Vec<WorkflowRunListRow>, WorkflowRunListError> {
    let mut budget = JournalReadBudget::new(MAX_ROWS, remaining);
    let mut runs = Vec::with_capacity(rows.len());
    for row in rows {
        let workflow_name: String = row.try_get("workflow_name")?;
        let run_id: String = row.try_get("run_id")?;
        let snapshot = if summary {
            row.try_get("snapshot")?
        } else {
            detail_snapshot(tx, &workflow_name, &run_id, &mut budget).await?
        };
        runs.push(WorkflowRunListRow {
            workflow_name,
            run_id,
            snapshot,
            resource_id: row.try_get("resource_id")?,
            created_at: WorkflowRunListTime::from_row(&row, "created_ms", "created_zoned")?,
            updated_at: WorkflowRunListTime::from_row(&row, "updated_ms", "updated_zoned")?,
            storage_version: Some(2),
        });
    }
    Ok(runs)
}

async fn read_page<'a>(
    tx: &mut Transaction<'_, Postgres>,
    filter: &PublicWorkflowRunFilter<'a>,
    header_owner: Option<(&'a str, &'a str)>,
) -> Result<WorkflowRunListPage, WorkflowRunListError> {
    let plan = V2ListPlan::new(
        "public",
        RunScope {
            workflow_name: Some(filter.workflow_name),
            project_id: Some(filter.project_id),
            resource_id: filter.resource_id,
            thread_id: None,
            status: filter.status,
            from: filter.from_ms.map(DateBound::WallMillis),
            to: filter.to_ms.map(DateBound::WallMillis),
            header_owner,
        },
    );
    let rows = read_admitted_rows(tx, &plan, filter.pagination, filter.summary).await?;
    let admission = rows.first().ok_or(sqlx::Error::RowNotFound)?;
    let len: i64 = admission.try_get("run_count")?;
    let bytes: i64 = admission.try_get("scanned_bytes")?;
    if len > MAX_ROWS || bytes > MAX_BYTES {
        return Err(WorkflowRunListError::Budget);
    }
    let total = plan.total(tx, filter.pagination, len).await?;
    let runs = if len == 0 {
        Vec::new()
    } else {
        materialize_page(tx, rows, filter.summary, MAX_BYTES - bytes).await?
    };
    Ok(WorkflowRunListPage { runs, total })
}

pub async fn list_public_v2_workflow_runs(
    pool: &PgPool,
    filter: PublicWorkflowRunFilter<'_>,
) -> Result<WorkflowRunListPage, WorkflowRunListError> {
    list_public_v2_workflow_runs_with_header_owner(pool, filter, None).await
}

pub async fn list_public_v2_workflow_runs_with_header_owner<'a>(
    pool: &PgPool,
    filter: PublicWorkflowRunFilter<'a>,
    header_owner: Option<(&'a str, &'a str)>,
) -> Result<WorkflowRunListPage, WorkflowRunListError> {
    if filter.workflow_name.is_empty()
        || filter.project_id.is_empty()
        || filter.pagination.is_some_and(|(limit, offset)| {
            limit <= 0 || offset < 0 || offset.checked_add(MAX_ROWS).is_none()
        })
    {
        return Err(WorkflowRunListError::InvalidArgument);
    }
    let result = tokio::time::timeout(MAX_READ_TIME, async {
        let mut tx = begin_read_snapshot(pool).await?;
        sqlx::query("SELECT set_config('statement_timeout', LEAST(COALESCE(NULLIF(setting::int, 0), 4000), 4000)::text, true) FROM pg_settings WHERE name = 'statement_timeout'")
            .execute(&mut *tx).await?;
        let page = read_page(&mut tx, &filter, header_owner).await?;
        tx.commit().await?;
        Ok(page)
    }).await;
    match result {
        Ok(Err(WorkflowRunListError::Database(sqlx::Error::Database(error))))
        | Ok(Err(WorkflowRunListError::FullRun(
            WorkflowFullRunError::Database(sqlx::Error::Database(error))
            | WorkflowFullRunError::StateRead(WorkflowStateReadError::Database(
                sqlx::Error::Database(error),
            )),
        ))) if error.code().as_deref() == Some("57014") => Err(WorkflowRunListError::Budget),
        Ok(result) => result,
        Err(_) => Err(WorkflowRunListError::Budget),
    }
}
