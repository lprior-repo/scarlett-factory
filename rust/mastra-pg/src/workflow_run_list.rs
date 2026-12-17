use std::time::Duration;

use serde_json::Value;
use sqlx::{PgPool, Postgres, Row, Transaction};
use thiserror::Error;

use super::{WhereClauses, WorkflowRunSummaryFilter, where_clauses};
use crate::{
    workflow_full_run::{WorkflowFullRunError, load_list_snapshot},
    workflow_legacy_snapshot::decode_snapshot,
    workflow_state_reads::{JournalReadBudget, WorkflowStateReadError, begin_read_snapshot},
};

const MAX_ROWS: i64 = 500;
const MAX_BYTES: i64 = 8 * 1024 * 1024;
const MAX_READ_TIME: Duration = Duration::from_secs(5);

pub struct PublicWorkflowRunFilter<'a> {
    pub workflow_name: &'a str,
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
    fn from_row(row: &sqlx::postgres::PgRow, ms: &str, zoned: &str) -> Result<Option<Self>, sqlx::Error> {
        let Some(ms) = row.try_get::<Option<i64>, _>(ms)? else { return Ok(None) };
        Ok(Some(Self { ms, zoned: row.try_get(zoned)? }))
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

struct V1Columns {
    snapshot_kind: String,
    resource: bool,
    created_z: bool,
    updated_z: bool,
}

impl V1Columns {
    async fn load(tx: &mut Transaction<'_, Postgres>) -> Result<Self, sqlx::Error> {
        let row = sqlx::query(r#"
            SELECT max(data_type) FILTER (WHERE column_name = 'snapshot') AS snapshot_kind,
                count(*) FILTER (WHERE column_name = 'resourceId') > 0 AS resource,
                count(*) FILTER (WHERE column_name = 'createdAtZ') > 0 AS created_z,
                count(*) FILTER (WHERE column_name = 'updatedAtZ') > 0 AS updated_z
            FROM information_schema.columns
            WHERE table_schema = 'public' AND table_name = 'mastra_workflow_snapshot'
        "#).fetch_one(&mut **tx).await?;
        Ok(Self {
            snapshot_kind: row.try_get("snapshot_kind")?,
            resource: row.try_get("resource")?,
            created_z: row.try_get("created_z")?,
            updated_z: row.try_get("updated_z")?,
        })
    }
}

fn date_bound(i: usize) -> String {
    let ms = format!("${i}::text::bigint");
    format!("(TIMESTAMP 'epoch' + make_interval(days => ({ms} / 86400000)::int) + ({ms} % 86400000)::int * INTERVAL '1 millisecond')")
}

fn summary(state: &str) -> String {
    format!("jsonb_strip_nulls(jsonb_build_object('status', {state} -> 'status', 'timestamp', {state} -> 'timestamp'))::text")
}

fn date_output(zoned: &str, naive: &str) -> String {
    let epoch = format!("floor(COALESCE(extract(epoch FROM {zoned}), extract(epoch FROM {naive})) * 1000)");
    format!("CASE WHEN COALESCE(isfinite({zoned}), isfinite({naive})) THEN {epoch}::bigint END")
}

fn page_sql(clauses: &WhereClauses<'_>, columns: &V1Columns, is_summary: bool) -> String {
    let resource = if columns.resource { "s.\"resourceId\"" } else { "NULL::text" };
    let created_z = if columns.created_z { "s.\"createdAtZ\"" } else { "NULL::timestamptz" };
    let updated_z = if columns.updated_z { "s.\"updatedAtZ\"" } else { "NULL::timestamptz" };
    let state = if columns.snapshot_kind == "jsonb" {
        "s.snapshot"
    } else {
        "regexp_replace(s.snapshot::text, '\\\\u(0000|[Dd][89A-Fa-f][0-9A-Fa-f]{2})', '', 'g')::jsonb"
    };
    let v1 = if is_summary { summary(state) } else { "s.snapshot::text".to_owned() };
    let v2 = if is_summary { summary("r.header") } else { "r.header::text".to_owned() };
    let payload = format!("CASE WHEN p.journal THEN {v2} ELSE {v1} END");
    let resource = format!("CASE WHEN p.journal THEN r.\"resourceId\" ELSE {resource} END");
    let created_z = format!("(CASE WHEN p.journal THEN r.\"createdAtZ\" ELSE {created_z} END)");
    let updated_z = format!("(CASE WHEN p.journal THEN r.\"updatedAtZ\" ELSE {updated_z} END)");
    let created = date_output(&created_z, "p.\"createdAt\"");
    let updated = date_output(&updated_z, "(CASE WHEN p.journal THEN r.\"updatedAt\" ELSE s.\"updatedAt\" END)");
    let limit = clauses.binds.len() + 1;
    let offset = limit + 1;
    let max_rows = offset + 1;
    let max_bytes = max_rows + 1;
    let (payload_bytes, wire_payload) = if is_summary {
        (format!("COALESCE(octet_length({payload}), 0)::bigint"), payload)
    } else {
        let stored = "COALESCE(pg_column_size(s.snapshot), pg_column_size(r.header), 0)";
        let token_bytes = r#"COALESCE(octet_length(r."runToken"), 0)"#;
        (
            format!("CASE WHEN {stored} > ${max_bytes}::bigint THEN {stored}::bigint ELSE COALESCE(octet_length({payload}), 0)::bigint END + {token_bytes}"),
            "s.snapshot::text".to_owned(),
        )
    };
    let join_storage = r#"
        LEFT JOIN public.mastra_workflow_snapshot s
          ON NOT p.journal AND (s.workflow_name, s.run_id) = (p.workflow_name, p.run_id)
        LEFT JOIN public.mastra_workflow_runs r
          ON p.journal AND (r.workflow_name, r.run_id) = (p.workflow_name, p.run_id)
    "#;
    format!(r#"
        WITH page AS MATERIALIZED (
            SELECT workflow_name, run_id, "createdAt", false AS journal
              FROM public.mastra_workflow_snapshot {v1_filter}
            UNION ALL
            SELECT workflow_name, run_id, "createdAt", true AS journal
              FROM public.mastra_workflow_runs {v2_filter}
            ORDER BY "createdAt" DESC, workflow_name, run_id, journal LIMIT ${limit} OFFSET ${offset}
        ), page_count AS MATERIALIZED (
            SELECT count(*) AS run_count FROM page
        ), measurable AS MATERIALIZED (
            SELECT * FROM page WHERE (SELECT run_count FROM page_count) <= ${max_rows}
        ), page_bytes AS MATERIALIZED (
            SELECT COALESCE(sum({payload_bytes} + octet_length(p.workflow_name) + octet_length(p.run_id)
                + COALESCE(octet_length({resource}), 0)), 0)::bigint AS scanned_bytes
            FROM measurable p {join_storage}
        ), admitted AS MATERIALIZED (
            SELECT * FROM measurable WHERE (SELECT scanned_bytes FROM page_bytes) <= ${max_bytes}
        )
        SELECT p.workflow_name, p.run_id, p.journal, c.run_count, b.scanned_bytes,
            {wire_payload} AS payload, {resource} AS resource_id,
            {created} AS created_ms, {updated} AS updated_ms,
            {created_z} IS NOT NULL AS created_zoned, {updated_z} IS NOT NULL AS updated_zoned
        FROM page_count c CROSS JOIN page_bytes b LEFT JOIN admitted p ON true {join_storage}
        ORDER BY p."createdAt" DESC, p.workflow_name, p.run_id, p.journal
    "#, v1_filter = clauses.v1, v2_filter = clauses.v2)
}

async fn count_runs(tx: &mut Transaction<'_, Postgres>, clauses: &WhereClauses<'_>) -> Result<i64, sqlx::Error> {
    let sql = format!("SELECT (SELECT count(*) FROM public.mastra_workflow_snapshot {}) + (SELECT count(*) FROM public.mastra_workflow_runs {})", clauses.v1, clauses.v2);
    clauses.binds.iter().fold(sqlx::query_scalar(&sql), |query, arg| query.bind(*arg))
        .fetch_one(&mut **tx).await
}

fn full_v1(raw: String, snapshot_kind: &str) -> Result<Value, serde_json::Error> {
    let decoded = decode_snapshot(&raw);
    if matches!(snapshot_kind, "json" | "jsonb") {
        return decoded.map(|value| match value {
            Value::String(text) => decode_snapshot(&text).unwrap_or(Value::String(text)),
            other => other,
        });
    }
    Ok(decoded.unwrap_or(Value::String(raw)))
}

async fn materialize_page(
    tx: &mut Transaction<'_, Postgres>,
    rows: Vec<sqlx::postgres::PgRow>,
    columns: &V1Columns,
    is_summary: bool,
    remaining: i64,
) -> Result<Vec<WorkflowRunListRow>, WorkflowRunListError> {
    let mut budget = JournalReadBudget::new(MAX_ROWS, remaining);
    let mut runs = Vec::with_capacity(rows.len());
    for row in rows {
        let workflow_name: String = row.try_get("workflow_name")?;
        let run_id: String = row.try_get("run_id")?;
        let journal: bool = row.try_get("journal")?;
        let snapshot = match (journal, is_summary) {
            (_, true) => decode_snapshot(row.try_get::<&str, _>("payload")?)?,
            (false, false) => match row.try_get::<Option<String>, _>("payload")? {
                Some(raw) => full_v1(raw, &columns.snapshot_kind)?,
                None => Value::Null,
            },
            (true, false) => match load_list_snapshot(tx, &workflow_name, &run_id, &mut budget).await {
                Ok(Some(snapshot)) => snapshot,
                Ok(None) => return Err(sqlx::Error::RowNotFound.into()),
                Err(WorkflowFullRunError::StateRead(WorkflowStateReadError::Budget)) => return Err(WorkflowRunListError::Budget),
                Err(error) => return Err(error.into()),
            },
        };
        runs.push(WorkflowRunListRow {
            workflow_name, run_id, snapshot, resource_id: row.try_get("resource_id")?,
            created_at: WorkflowRunListTime::from_row(&row, "created_ms", "created_zoned")?,
            updated_at: WorkflowRunListTime::from_row(&row, "updated_ms", "updated_zoned")?,
            storage_version: journal.then_some(2),
        });
    }
    Ok(runs)
}

async fn read_page(
    tx: &mut Transaction<'_, Postgres>,
    filter: &PublicWorkflowRunFilter<'_>,
) -> Result<WorkflowRunListPage, WorkflowRunListError> {
    let columns = V1Columns::load(tx).await?;
    let from = filter.from_ms.map(|ms| ms.to_string());
    let to = filter.to_ms.map(|ms| ms.to_string());
    let storage_filter = WorkflowRunSummaryFilter {
        schema: "public", workflow_name: Some(filter.workflow_name),
        from_date: from.as_deref(), to_date: to.as_deref(), resource_id: filter.resource_id,
        status: filter.status, thread_id: None, per_page: None, page: None,
    };
    let clauses = where_clauses(&storage_filter, columns.snapshot_kind == "jsonb", columns.resource, date_bound);
    let sql = page_sql(&clauses, &columns, filter.summary);
    let (limit, offset) = filter.pagination.unwrap_or((MAX_ROWS + 1, 0));
    let rows = clauses.binds.iter().fold(sqlx::query(&sql), |query, arg| query.bind(*arg))
        .bind(limit.min(MAX_ROWS + 1)).bind(offset).bind(MAX_ROWS).bind(MAX_BYTES)
        .fetch_all(&mut **tx).await?;
    let admission = rows.first().ok_or(sqlx::Error::RowNotFound)?;
    let len: i64 = admission.try_get("run_count")?;
    let bytes: i64 = admission.try_get("scanned_bytes")?;
    if len > MAX_ROWS || bytes > MAX_BYTES {
        return Err(WorkflowRunListError::Budget);
    }
    let total = if filter.pagination.is_some() && (len == limit || (len == 0 && offset > 0)) {
        count_runs(tx, &clauses).await?
    } else {
        offset + len
    };
    let runs = if len == 0 {
        Vec::new()
    } else {
        materialize_page(tx, rows, &columns, filter.summary, MAX_BYTES - bytes).await?
    };
    Ok(WorkflowRunListPage { runs, total })
}

pub async fn list_public_workflow_runs(
    pool: &PgPool,
    filter: PublicWorkflowRunFilter<'_>,
) -> Result<WorkflowRunListPage, WorkflowRunListError> {
    if filter.workflow_name.is_empty() || filter.pagination.is_some_and(|(limit, offset)| {
        limit <= 0 || offset < 0 || offset.checked_add(MAX_ROWS).is_none()
    }) {
        return Err(WorkflowRunListError::InvalidArgument);
    }
    let result = tokio::time::timeout(MAX_READ_TIME, async {
        let mut tx = begin_read_snapshot(pool).await?;
        sqlx::query("SELECT set_config('statement_timeout', LEAST(COALESCE(NULLIF(setting::int, 0), 4000), 4000)::text, true) FROM pg_settings WHERE name = 'statement_timeout'")
            .execute(&mut *tx).await?;
        let page = read_page(&mut tx, &filter).await?;
        tx.commit().await?;
        Ok(page)
    }).await;
    match result {
        Ok(Err(WorkflowRunListError::Database(sqlx::Error::Database(error))))
        | Ok(Err(WorkflowRunListError::FullRun(
            WorkflowFullRunError::Database(sqlx::Error::Database(error))
            | WorkflowFullRunError::StateRead(WorkflowStateReadError::Database(sqlx::Error::Database(error))),
        ))) if error.code().as_deref() == Some("57014") => Err(WorkflowRunListError::Budget),
        Ok(result) => result,
        Err(_) => Err(WorkflowRunListError::Budget),
    }
}
