use serde_json::Value;
use sqlx::{PgPool, Postgres, QueryBuilder, Row, Transaction};
use thiserror::Error;

use crate::pg::workflow_state_reads::begin_read_snapshot;

#[path = "workflow_run_list.rs"]
mod run_list;
pub use run_list::{
    PublicWorkflowRunFilter, WorkflowRunListError, WorkflowRunListPage, WorkflowRunListRow,
    WorkflowRunListTime, list_public_v2_workflow_runs,
    list_public_v2_workflow_runs_with_header_owner,
};

const ORDER: &str = r#"p."createdAt" DESC, p.workflow_name, p.run_id"#;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkflowRunSummaryFilter<'a> {
    pub schema: &'a str,
    pub workflow_name: Option<&'a str>,
    pub from_date: Option<&'a str>,
    pub to_date: Option<&'a str>,
    pub per_page: Option<PerPage>,
    pub page: Option<i64>,
    pub project_id: Option<&'a str>,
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

#[derive(Clone, Copy)]
enum DateBound<'a> {
    Zoned(&'a str),
    WallMillis(i64),
}

impl<'a> DateBound<'a> {
    fn zoned(value: Option<&'a str>) -> Option<Self> {
        value.filter(|text| !text.is_empty()).map(Self::Zoned)
    }

    fn push(self, query: &mut QueryBuilder<'a, Postgres>) {
        match self {
            Self::Zoned(text) => {
                query
                    .push("(")
                    .push_bind(text)
                    .push("::text::timestamptz AT TIME ZONE 'UTC')");
            }
            Self::WallMillis(ms) => {
                query
                    .push("(TIMESTAMP 'epoch' + make_interval(days => (")
                    .push_bind(ms)
                    .push("::bigint / 86400000)::int) + (")
                    .push_bind(ms)
                    .push("::bigint % 86400000)::int * INTERVAL '1 millisecond')");
            }
        }
    }
}

struct RunScope<'a> {
    workflow_name: Option<&'a str>,
    project_id: Option<&'a str>,
    resource_id: Option<&'a str>,
    thread_id: Option<&'a str>,
    status: Option<&'a str>,
    from: Option<DateBound<'a>>,
    to: Option<DateBound<'a>>,
    header_owner: Option<(&'a str, &'a str)>,
}

struct V2ListPlan<'a> {
    table: String,
    scope: RunScope<'a>,
}

impl<'a> V2ListPlan<'a> {
    fn new(schema: &str, scope: RunScope<'a>) -> Self {
        let table = format!(
            r#""{}"."scarlett_workflow_runs""#,
            schema.replace('"', "\"\"")
        );
        Self { table, scope }
    }

    fn push_scope(&self, query: &mut QueryBuilder<'a, Postgres>) {
        let mut join = " WHERE ";
        for (column, value) in [
            ("p.workflow_name", self.scope.workflow_name),
            ("p.project_id", self.scope.project_id),
            ("p.status", self.scope.status),
            (r#"p."resourceId""#, self.scope.resource_id),
            (r#"p."threadId""#, self.scope.thread_id),
        ] {
            if let Some(value) = value.filter(|text| !text.is_empty()) {
                query.push(join).push(column).push(" = ").push_bind(value);
                join = " AND ";
            }
        }
        if let Some((key, owner)) = self.scope.header_owner {
            query
                .push(join)
                .push("COALESCE(p.header ->> ")
                .push_bind(key)
                .push(", 'local') = ")
                .push_bind(owner);
            join = " AND ";
        }
        for (comparison, bound) in [
            (r#"p."createdAt" >= "#, self.scope.from),
            (r#"p."createdAt" <= "#, self.scope.to),
        ] {
            if let Some(bound) = bound {
                query.push(join).push(comparison);
                bound.push(query);
                join = " AND ";
            }
        }
    }

    fn page_query(&self, pagination: Option<(i64, i64)>) -> QueryBuilder<'a, Postgres> {
        let mut query = QueryBuilder::new(format!(
            r#"WITH page AS MATERIALIZED (
                SELECT p.workflow_name, p.run_id, p."createdAt" FROM {} p"#,
            self.table
        ));
        self.push_scope(&mut query);
        query.push(" ORDER BY ").push(ORDER);
        if let Some((limit, offset)) = pagination {
            query
                .push(" LIMIT ")
                .push_bind(limit)
                .push(" OFFSET ")
                .push_bind(offset);
        }
        query.push(")");
        query
    }

    fn run_join_target(&self) -> String {
        format!(
            "{} r ON (r.workflow_name, r.run_id) = (p.workflow_name, p.run_id)",
            self.table
        )
    }

    async fn total(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        pagination: Option<(i64, i64)>,
        page_len: i64,
    ) -> Result<i64, sqlx::Error> {
        let Some((limit, offset)) = pagination else {
            return Ok(page_len);
        };
        if page_len < limit && (page_len > 0 || offset == 0) {
            return offset.checked_add(page_len).ok_or_else(|| {
                sqlx::Error::Protocol("workflow run count exceeds the supported range".into())
            });
        }
        let mut query = QueryBuilder::new(format!("SELECT count(*) FROM {} p", self.table));
        self.push_scope(&mut query);
        query.build_query_scalar().fetch_one(&mut **tx).await
    }
}

#[derive(Clone, Copy)]
enum SummaryFields {
    Public,
    Background,
}

fn summary_projection(fields: SummaryFields) -> String {
    let parent = match fields {
        SummaryFields::Public => "",
        SummaryFields::Background => {
            r#",
            'parentWorkflow', CASE
                WHEN jsonb_typeof(r.header #> '{parentWorkflow,workflowId}') = 'string'
                 AND jsonb_typeof(r.header #> '{parentWorkflow,runId}') = 'string'
                 AND r.header #>> '{parentWorkflow,workflowId}' <> ''
                 AND r.header #>> '{parentWorkflow,runId}' <> ''
                THEN jsonb_build_object(
                    'workflowId', r.header #> '{parentWorkflow,workflowId}',
                    'runId', r.header #> '{parentWorkflow,runId}'
                )
            END"#
        }
    };
    format!(
        "jsonb_strip_nulls(jsonb_build_object(\n            'status', r.header -> 'status', 'timestamp', r.header -> 'timestamp'{parent}\n        ))"
    )
}

fn summary_pagination(
    filter: &WorkflowRunSummaryFilter<'_>,
) -> Result<Option<(i64, i64)>, WorkflowRunSummaryError> {
    let (Some(PerPage::Count(count)), Some(page)) = (filter.per_page, filter.page) else {
        return Ok(None);
    };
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
    Ok(Some((count, offset)))
}

pub async fn list_v2_workflow_run_summaries(
    pool: &PgPool,
    filter: WorkflowRunSummaryFilter<'_>,
) -> Result<WorkflowRunSummaryPage, WorkflowRunSummaryError> {
    if filter.schema.is_empty() || filter.schema.contains('\0') {
        return Err(WorkflowRunSummaryError::InvalidArgument(
            "schema must be a non-empty SQL identifier",
        ));
    }
    let project_id = filter
        .project_id
        .filter(|project_id| !project_id.is_empty())
        .ok_or(WorkflowRunSummaryError::InvalidArgument(
            "project_id must be a non-empty project scope",
        ))?;
    let pagination = summary_pagination(&filter)?;
    let plan = V2ListPlan::new(
        filter.schema,
        RunScope {
            workflow_name: filter.workflow_name,
            project_id: Some(project_id),
            resource_id: filter.resource_id,
            thread_id: filter.thread_id,
            status: filter.status,
            from: DateBound::zoned(filter.from_date),
            to: DateBound::zoned(filter.to_date),
            header_owner: None,
        },
    );
    let mut tx = begin_read_snapshot(pool).await?;
    let mut query = plan.page_query(pagination);
    let summary = summary_projection(SummaryFields::Background);
    let runs_table = plan.run_join_target();
    query.push(format!(
        r#"
        SELECT p.workflow_name, p.run_id, {summary} AS snapshot, r."resourceId",
            to_char(COALESCE(r."createdAtZ", p."createdAt") AT TIME ZONE 'UTC',
                'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS created_at,
            to_char(COALESCE(r."updatedAtZ", r."updatedAt") AT TIME ZONE 'UTC',
                'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"') AS updated_at
        FROM page p JOIN {runs_table}
        ORDER BY {ORDER}
        "#
    ));
    let runs = query
        .build()
        .try_map(|row: sqlx::postgres::PgRow| {
            Ok(WorkflowRunSummary {
                workflow_name: row.try_get("workflow_name")?,
                run_id: row.try_get("run_id")?,
                snapshot: row.try_get("snapshot")?,
                resource_id: row.try_get("resourceId")?,
                created_at: row.try_get("created_at")?,
                updated_at: row.try_get("updated_at")?,
                storage_version: Some(2),
            })
        })
        .fetch_all(&mut *tx)
        .await?;
    let len =
        i64::try_from(runs.len()).map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
    let total = plan.total(&mut tx, pagination, len).await?;
    tx.commit().await?;
    Ok(WorkflowRunSummaryPage { runs, total })
}
