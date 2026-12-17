use serde_json::Value;
use sqlx::{PgPool, Row};
use thiserror::Error;

#[path = "workflow_run_list.rs"]
mod run_list;
pub use run_list::{
    PublicWorkflowRunFilter, WorkflowRunListError, WorkflowRunListPage, WorkflowRunListRow,
    WorkflowRunListTime, list_public_workflow_runs,
};

const SNAPSHOTS: &str = "mastra_workflow_snapshot";
const RUNS: &str = "mastra_workflow_runs";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkflowRunSummaryFilter<'a> {
    pub schema: &'a str,
    pub workflow_name: Option<&'a str>,
    pub from_date: Option<&'a str>,
    pub to_date: Option<&'a str>,
    pub per_page: Option<PerPage>,
    pub page: Option<i64>,
    pub resource_id: Option<&'a str>,
    pub thread_id: Option<&'a str>,
    pub status: Option<&'a str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PerPage {
    All,
    Count(i64),
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorkflowRunSummary {
    pub workflow_name: String,
    pub run_id: String,
    pub snapshot: Value,
    pub resource_id: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub storage_version: Option<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WorkflowRunSummaryPage {
    pub runs: Vec<WorkflowRunSummary>,
    pub total: i64,
}

#[derive(Debug, Error)]
pub enum WorkflowRunSummaryError {
    #[error("invalid workflow summary list argument: {0}")]
    InvalidArgument(&'static str),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

#[derive(Clone, Debug)]
struct WhereClauses<'a> {
    v1: String,
    v2: String,
    binds: Vec<&'a str>,
}

fn ident(value: &str) -> Result<String, WorkflowRunSummaryError> {
    if value.is_empty() || value.contains('\0') {
        return Err(WorkflowRunSummaryError::InvalidArgument(
            "schema must be a non-empty SQL identifier",
        ));
    }
    Ok(format!("\"{}\"", value.replace('"', "\"\"")))
}

async fn column_type(
    pool: &PgPool,
    schema: &str,
    table: &str,
    column: &str,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar::<_, String>("SELECT data_type FROM information_schema.columns WHERE table_schema = $1 AND table_name = $2 AND column_name = $3")
        .bind(schema).bind(table).bind(column).fetch_optional(pool).await
}

fn snapshot_summary(state: &str) -> String {
    format!(
        "(SELECT jsonb_strip_nulls(jsonb_build_object('status', r.status, 'timestamp', r.\"timestamp\", 'parentWorkflow', CASE WHEN jsonb_typeof(r.\"parentWorkflow\" -> 'workflowId') = 'string' AND jsonb_typeof(r.\"parentWorkflow\" -> 'runId') = 'string' AND r.\"parentWorkflow\" ->> 'workflowId' <> '' AND r.\"parentWorkflow\" ->> 'runId' <> '' THEN jsonb_build_object('workflowId', r.\"parentWorkflow\" -> 'workflowId', 'runId', r.\"parentWorkflow\" -> 'runId') END)) FROM (SELECT {state} AS state OFFSET 0) AS summary_source, jsonb_to_record(CASE WHEN jsonb_typeof(summary_source.state) = 'object' THEN summary_source.state END) AS r(status jsonb, \"timestamp\" jsonb, \"parentWorkflow\" jsonb))"
    )
}

fn nonempty(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.is_empty())
}

fn where_clauses<'a>(
    filter: &WorkflowRunSummaryFilter<'a>,
    snapshot_jsonb: bool,
    snapshot_resource: bool,
    date_bound: fn(usize) -> String,
) -> WhereClauses<'a> {
    let mut binds = Vec::new();
    let mut v1 = Vec::new();
    let mut v2 = Vec::new();
    let mut index = 1;
    if let Some(value) = nonempty(filter.workflow_name) {
        binds.push(value);
        v1.push(format!("workflow_name = ${index}"));
        v2.push(format!("workflow_name = ${index}"));
        index += 1;
    }
    if let Some(value) = nonempty(filter.status) {
        binds.push(value);
        let status_expr = if snapshot_jsonb {
            "snapshot ->> 'status'"
        } else {
            "regexp_replace(snapshot::text, '\\\\u(0000|[Dd][89A-Fa-f][0-9A-Fa-f]{2})', '', 'g')::jsonb ->> 'status'"
        };
        v1.push(format!("{status_expr} = ${index}"));
        v2.push(format!("status = ${index}"));
        index += 1;
    }
    if let Some(value) = nonempty(filter.resource_id) {
        binds.push(value);
        if snapshot_resource {
            v1.push(format!("\"resourceId\" = ${index}"));
        }
        v2.push(format!("\"resourceId\" = ${index}"));
        index += 1;
    }
    if let Some(value) = nonempty(filter.thread_id) {
        binds.push(value);
        if snapshot_jsonb {
            v1.push(format!("COALESCE(jsonb_path_query_first(snapshot, '$.context.* ? (@.status == \"suspended\").suspendPayload.__streamState.messageList.memoryInfo.threadId') #>> '{{}}', snapshot #>> '{{context,input,messageListState,memoryInfo,threadId}}') = ${index}"));
        }
        v2.push(format!("\"threadId\" = ${index}"));
        index += 1;
    }
    if let Some(value) = nonempty(filter.from_date) {
        binds.push(value);
        let condition = format!("\"createdAt\" >= {}", date_bound(index));
        v1.push(condition.clone());
        v2.push(condition);
        index += 1;
    }
    if let Some(value) = nonempty(filter.to_date) {
        binds.push(value);
        let condition = format!("\"createdAt\" <= {}", date_bound(index));
        v1.push(condition.clone());
        v2.push(condition);
    }
    let join = |items: Vec<String>| {
        if items.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", items.join(" AND "))
        }
    };
    WhereClauses {
        v1: join(v1),
        v2: join(v2),
        binds,
    }
}

struct SnapshotColumns {
    resource: bool,
    created_z: bool,
    updated_z: bool,
}

fn build_query(
    schema: &str,
    where_clauses: &WhereClauses<'_>,
    snapshot: &str,
    columns: SnapshotColumns,
    limit: bool,
) -> String {
    let snapshots = format!("{schema}.\"{SNAPSHOTS}\"");
    let runs = format!("{schema}.\"{RUNS}\"");
    let resource = if columns.resource {
        "\"resourceId\""
    } else {
        "NULL::text AS \"resourceId\""
    };
    let created_z = if columns.created_z {
        "\"createdAtZ\""
    } else {
        "NULL::timestamptz AS \"createdAtZ\""
    };
    let updated_z = if columns.updated_z {
        "\"updatedAtZ\""
    } else {
        "NULL::timestamptz AS \"updatedAtZ\""
    };
    let v1_summary = snapshot_summary(snapshot);
    let v2_summary = snapshot_summary("header");
    let branches = format!(
        "SELECT workflow_name, run_id, {resource}, {v1_summary} AS snapshot, \"createdAt\", {created_z}, \"updatedAt\", {updated_z}, false AS is_journal FROM {snapshots} {} \
         UNION ALL SELECT workflow_name, run_id, \"resourceId\", {v2_summary} AS snapshot, \"createdAt\", \"createdAtZ\", \"updatedAt\", \"updatedAtZ\", true AS is_journal FROM {runs} {}",
        where_clauses.v1, where_clauses.v2,
    );
    let page_clause = if limit {
        format!(
            " LIMIT ${} OFFSET ${}",
            where_clauses.binds.len() + 1,
            where_clauses.binds.len() + 2
        )
    } else {
        String::new()
    };
    format!(
        "SELECT p.workflow_name, p.run_id, p.snapshot, p.\"resourceId\", p.is_journal, to_char(COALESCE(p.\"createdAtZ\", p.\"createdAt\") AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"') AS created_at, to_char(COALESCE(p.\"updatedAtZ\", p.\"updatedAt\") AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"') AS updated_at FROM ({branches} ORDER BY \"createdAt\" DESC{page_clause}) p ORDER BY p.\"createdAt\" DESC"
    )
}

pub async fn list_workflow_run_summaries(
    pool: &PgPool,
    filter: WorkflowRunSummaryFilter<'_>,
) -> Result<WorkflowRunSummaryPage, WorkflowRunSummaryError> {
    let schema = ident(filter.schema)?;
    let pagination = match (filter.per_page, filter.page) {
        (Some(PerPage::Count(count)), Some(page)) => {
            if count < 0 {
                return Err(WorkflowRunSummaryError::InvalidArgument(
                    "perPage must be >= 0",
                ));
            }
            let offset = page
                .checked_mul(count)
                .filter(|offset| *offset >= 0)
                .ok_or(WorkflowRunSummaryError::InvalidArgument(
                    "invalid page offset",
                ))?;
            Some((count, offset))
        }
        _ => None,
    };
    let snapshot_type = column_type(pool, filter.schema, SNAPSHOTS, "snapshot").await?;
    let columns = SnapshotColumns {
        resource: column_type(pool, filter.schema, SNAPSHOTS, "resourceId")
            .await?
            .is_some(),
        created_z: column_type(pool, filter.schema, SNAPSHOTS, "createdAtZ")
            .await?
            .is_some(),
        updated_z: column_type(pool, filter.schema, SNAPSHOTS, "updatedAtZ")
            .await?
            .is_some(),
    };
    let snapshot_jsonb = snapshot_type.as_deref() == Some("jsonb");
    let v1_snapshot = if snapshot_jsonb {
        "snapshot"
    } else {
        "regexp_replace(snapshot::text, '\\\\u(0000|[Dd][89A-Fa-f][0-9A-Fa-f]{2})', '', 'g')::jsonb"
    };
    let clauses = where_clauses(&filter, snapshot_jsonb, columns.resource, |i| {
        format!("${i}::timestamptz")
    });
    let sql = build_query(
        &schema,
        &clauses,
        v1_snapshot,
        columns,
        pagination.is_some(),
    );
    let query = clauses
        .binds
        .iter()
        .fold(sqlx::query(&sql), |q, text| q.bind(*text));
    let query = match pagination {
        Some((limit, offset)) => query.bind(limit).bind(offset),
        None => query,
    };
    let rows = query.fetch_all(pool).await?;
    let runs = rows
        .into_iter()
        .map(|row| {
            Ok::<_, sqlx::Error>(WorkflowRunSummary {
                workflow_name: row.try_get("workflow_name")?,
                run_id: row.try_get("run_id")?,
                snapshot: row.try_get("snapshot")?,
                resource_id: row.try_get("resourceId")?,
                created_at: row.try_get("created_at")?,
                updated_at: row.try_get("updated_at")?,
                storage_version: row.try_get::<bool, _>("is_journal")?.then_some(2),
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let page_len = runs.len() as i64;
    let total = match pagination {
        Some((limit, offset)) if page_len == limit || (page_len == 0 && offset > 0) => {
            let count_sql = format!(
                "SELECT (SELECT COUNT(*) FROM {schema}.\"{SNAPSHOTS}\" {}) + (SELECT COUNT(*) FROM {schema}.\"{RUNS}\" {})",
                clauses.v1, clauses.v2
            );
            clauses
                .binds
                .iter()
                .fold(sqlx::query_scalar::<_, i64>(&count_sql), |q, text| {
                    q.bind(*text)
                })
                .fetch_one(pool)
                .await?
        }
        Some((_, offset)) => offset + page_len,
        None => page_len,
    };
    Ok(WorkflowRunSummaryPage { runs, total })
}
