use std::collections::HashMap;
use std::future::Future;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use jiff::Timestamp;
use scarlett_runtime::api_runs::{self, ApiRunError};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, QueryBuilder, Row, postgres::PgRow};
use uuid::Uuid;

use super::runs::access::Scope;
use super::runs::codec::RunId;
use super::runs::port::{
    ArchiveOutcome, BoardColumn, Deletion, Direction, Identity, ListPage, ListQuery, Resolution,
    RunStore, RunView, Settings, Sort, StoreError,
};
use super::runs::shape::{FailureReason, RunRecord, RunStatus};
use crate::units::run_api_sandboxes_cleanup::{CleanupOutcome, RemoteCleanup};
use crate::units::run_api_sandboxes_driver::DriverProviders;
use crate::units::contract::ProjectScope;

#[cfg(test)]
#[path = "store/tests.rs"]
mod tests;

const MAX_ENRICHMENT_BATCH: usize = 100;

#[derive(Clone)]
pub struct PgRunStore {
    pool: PgPool,
    cleanup: RemoteCleanup,
}

struct SandboxDeleteHook;

impl api_runs::DeleteHook for SandboxDeleteHook {
    fn before_commit<'a>(
        &'a self,
        tx: &'a mut sqlx::Transaction<'_, sqlx::Postgres>,
        scope: &'a api_runs::Scope,
        run: Uuid,
    ) -> std::pin::Pin<Box<dyn Future<Output = Result<(), ApiRunError>> + Send + 'a>> {
        Box::pin(RemoteCleanup::request(tx, scope, run))
    }
}

impl PgRunStore {
    pub fn new(pool: PgPool) -> Self {
        let drivers = DriverProviders::new(pool.clone());
        Self {
            cleanup: RemoteCleanup::new(pool.clone(), drivers),
            pool,
        }
    }

    fn runtime_scope(scope: &Scope) -> Result<api_runs::Scope, StoreError> {
        api_runs::Scope::new(scope.org(), scope.project().to_string()).map_err(map_error)
    }

    fn uuid(id: RunId) -> Uuid {
        Uuid::from_u128(id.as_u128())
    }

    async fn get_runtime(&self, scope: &Scope, id: RunId) -> Result<api_runs::Run, StoreError> {
        api_runs::get(&self.pool, &Self::runtime_scope(scope)?, Self::uuid(id))
            .await
            .map_err(map_error)
    }

    async fn table_exists(&self, table: &str) -> Result<bool, StoreError> {
        sqlx::query_scalar::<_, bool>("SELECT to_regclass($1) IS NOT NULL")
            .bind(table)
            .fetch_one(&self.pool)
            .await
            .map_err(|_| StoreError::Database)
    }

    async fn column_exists(&self, table: &str, column: &str) -> Result<bool, StoreError> {
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM information_schema.columns
             WHERE table_schema = 'public' AND table_name = $1 AND column_name = $2)",
        )
        .bind(table)
        .bind(column)
        .fetch_one(&self.pool)
        .await
        .map_err(|_| StoreError::Database)
    }

    async fn get_row(&self, scope: &Scope, id: RunId) -> Result<PgRow, StoreError> {
        let mut query = QueryBuilder::<Postgres>::new(SELECT);
        query.push(" WHERE m.org = ").push_bind(scope.org());
        query
            .push(" AND m.project_id = ")
            .push_bind(scope.project().to_string());
        query.push(" AND m.run_id = ").push_bind(Self::uuid(id));
        query
            .build()
            .fetch_optional(&self.pool)
            .await
            .map_err(|_| StoreError::Database)?
            .ok_or(StoreError::NotFound)
    }

    fn row_view(&self, row: &PgRow) -> Result<RunView, StoreError> {
        let children = row
            .try_get::<i64, _>("children")
            .map_err(|_| StoreError::Database)?;
        Ok(RunView {
            run: record_of(row)?,
            children: u64::try_from(children).map_err(|_| StoreError::Database)?,
            observed_at: Timestamp::now(),
        })
    }

    async fn found(&self, scope: &Scope, row: &PgRow) -> Result<RunView, StoreError> {
        let mut view = self.row_view(row)?;
        self.enrich(scope, std::slice::from_mut(&mut view)).await?;
        Ok(view)
    }

    async fn enrich(&self, scope: &Scope, runs: &mut [RunView]) -> Result<(), StoreError> {
        for batch in runs.chunks_mut(MAX_ENRICHMENT_BATCH) {
            self.enrich_batch(scope, batch).await?;
        }
        Ok(())
    }

    async fn enrich_batch(&self, scope: &Scope, runs: &mut [RunView]) -> Result<(), StoreError> {
        if runs.is_empty() {
            return Ok(());
        }
        let ids: Vec<Uuid> = runs.iter().map(|view| Self::uuid(view.run.id)).collect();
        let index: HashMap<Uuid, usize> = runs
            .iter()
            .enumerate()
            .map(|(position, view)| (Self::uuid(view.run.id), position))
            .collect();
        if self
            .table_exists("public.scarlett_api_run_definitions")
            .await?
        {
            self.apply_definitions(scope, &ids, &index, runs).await?;
        }
        if self
            .table_exists("public.scarlett_api_automation_runs")
            .await?
        {
            self.apply_automations(scope, &ids, &index, runs).await?;
        }
        Ok(())
    }

    async fn apply_definitions(
        &self,
        scope: &Scope,
        ids: &[Uuid],
        index: &HashMap<Uuid, usize>,
        runs: &mut [RunView],
    ) -> Result<(), StoreError> {
        let mut query = QueryBuilder::<Postgres>::new(
            "SELECT DISTINCT ON (native_run_id) native_run_id, workflow_name, workflow_slug,
                    graph_name, node_count, edge_count, created_by, goal, labels
             FROM public.scarlett_api_run_definitions WHERE org = ",
        );
        query.push_bind(scope.org());
        query.push(" AND project_id = ").push_bind(scope.project());
        query
            .push(" AND native_run_id = ANY(")
            .push_bind(ids.to_vec());
        query.push(") ORDER BY native_run_id, created_at DESC");
        let rows = query
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(|_| StoreError::Database)?;
        for row in &rows {
            let id = row
                .try_get::<Option<Uuid>, _>("native_run_id")
                .map_err(|_| StoreError::Database)?
                .ok_or(StoreError::Database)?;
            let Some(position) = index.get(&id).copied() else {
                continue;
            };
            let Some(view) = runs.get_mut(position) else {
                continue;
            };
            apply_definition(&mut view.run, row)?;
        }
        Ok(())
    }

    async fn apply_automations(
        &self,
        scope: &Scope,
        ids: &[Uuid],
        index: &HashMap<Uuid, usize>,
        runs: &mut [RunView],
    ) -> Result<(), StoreError> {
        let resolved_column = self
            .column_exists(
                "scarlett_api_automation_runs",
                "workflow_source_resolved_sha",
            )
            .await?;
        let mut query = QueryBuilder::<Postgres>::new(
            "SELECT run_id, automation_id, automation_name, trigger_id, workflow_source_json",
        );
        if resolved_column {
            query.push(", workflow_source_resolved_sha");
        }
        query.push(" FROM public.scarlett_api_automation_runs WHERE org = ");
        query.push_bind(scope.org());
        query
            .push(" AND project = ")
            .push_bind(scope.project().to_string());
        query.push(" AND run_id = ANY(").push_bind(ids.to_vec());
        query.push(")");
        let rows = query
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(|_| StoreError::Database)?;
        for row in &rows {
            let id = row
                .try_get::<Uuid, _>("run_id")
                .map_err(|_| StoreError::Database)?;
            let Some(position) = index.get(&id).copied() else {
                continue;
            };
            let Some(view) = runs.get_mut(position) else {
                continue;
            };
            let snapshot = row
                .try_get::<Option<Value>, _>("workflow_source_json")
                .map_err(|_| StoreError::Database)?;
            let resolved = if resolved_column {
                row.try_get::<Option<String>, _>("workflow_source_resolved_sha")
                    .map_err(|_| StoreError::Database)?
            } else {
                None
            };
            view.run.automation = Some(json!({
                "id": row.try_get::<String, _>("automation_id").map_err(|_| StoreError::Database)?,
                "name": row.try_get::<String, _>("automation_name").map_err(|_| StoreError::Database)?,
                "trigger_id": row.try_get::<String, _>("trigger_id").map_err(|_| StoreError::Database)?,
                "workflow_source": automation_source(snapshot, resolved),
            }));
        }
        Ok(())
    }
}

fn apply_definition(run: &mut RunRecord, row: &PgRow) -> Result<(), StoreError> {
    run.workflow_name = Some(
        row.try_get("workflow_name")
            .map_err(|_| StoreError::Database)?,
    );
    run.workflow_slug = Some(
        row.try_get("workflow_slug")
            .map_err(|_| StoreError::Database)?,
    );
    run.graph_name = Some(
        row.try_get("graph_name")
            .map_err(|_| StoreError::Database)?,
    );
    run.node_count = Some(
        row.try_get("node_count")
            .map_err(|_| StoreError::Database)?,
    );
    run.edge_count = Some(
        row.try_get("edge_count")
            .map_err(|_| StoreError::Database)?,
    );
    run.created_by = Some(
        row.try_get("created_by")
            .map_err(|_| StoreError::Database)?,
    );
    run.goal = row.try_get("goal").map_err(|_| StoreError::Database)?;
    run.labels = row.try_get("labels").map_err(|_| StoreError::Database)?;
    Ok(())
}

fn automation_source(snapshot: Option<Value>, resolved: Option<String>) -> Option<Value> {
    let snapshot = snapshot?;
    let object = snapshot.as_object()?;
    let mut source = serde_json::Map::new();
    for key in ["repo", "branch"] {
        let value = object.get(key)?.as_str()?;
        source.insert(key.to_owned(), Value::String(value.to_owned()));
    }
    for key in ["tag", "sha"] {
        if let Some(value) = object.get(key).and_then(Value::as_str) {
            source.insert(key.to_owned(), Value::String(value.to_owned()));
        }
    }
    source.insert("resolved_sha".to_owned(), Value::String(resolved?));
    Some(Value::Object(source))
}

fn goal_of(context: Option<&Value>) -> String {
    context
        .and_then(|context| context.get("goal"))
        .and_then(|goal| match goal {
            Value::String(goal) => Some(goal.clone()),
            Value::Object(goal) => goal.get("value").and_then(Value::as_str).map(str::to_owned),
            _ => None,
        })
        .unwrap_or_default()
}

fn repository_of(context: Option<&Value>) -> Option<String> {
    context
        .and_then(|context| {
            context
                .get("repository_origin_url")
                .or_else(|| context.get("origin_url"))
        })
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn setting<'a>(settings: &'a Value, key: &str) -> Option<&'a str> {
    settings.get(key).and_then(Value::as_str)
}

fn graph_counts(source: &str) -> (Option<i64>, Option<i64>) {
    if source.len() > scarlett_flow::yaml_guard::MAX_SOURCE_BYTES {
        return (None, None);
    }
    let Ok(checked) = scarlett_flow::yaml::load(source) else {
        return (None, None);
    };
    let graph = checked.graph();
    (
        i64::try_from(graph.nodes.len()).ok(),
        i64::try_from(graph.edges.len()).ok(),
    )
}

fn column<T>(row: &PgRow, name: &str) -> Result<T, StoreError>
where
    T: for<'r> sqlx::Decode<'r, Postgres> + sqlx::Type<Postgres>,
{
    row.try_get(name).map_err(|_| StoreError::Database)
}

fn optional_timestamp(row: &PgRow, name: &str) -> Result<Option<Timestamp>, StoreError> {
    column::<Option<DateTime<Utc>>>(row, name)?
        .map(timestamp)
        .transpose()
}

fn record_of(row: &PgRow) -> Result<RunRecord, StoreError> {
    let id = column::<Uuid>(row, "run_id")?;
    let workflow = column::<Option<String>>(row, "workflow")?;
    let context = column::<Option<Value>>(row, "context")?;
    let settings = column::<Value>(row, "settings")?;
    let (node_count, edge_count) = graph_counts(&column::<String>(row, "graph_source")?);
    let slug = setting(&settings, "workflow_slug")
        .map(str::to_owned)
        .or_else(|| workflow.clone());
    Ok(RunRecord {
        id: RunId::from_u128(id.as_u128()),
        title: column(row, "title")?,
        status: flow_status(&column::<String>(row, "status")?)?,
        parent_id: column::<Option<Uuid>>(row, "parent_run")?
            .map(|parent| RunId::from_u128(parent.as_u128())),
        archived_at: optional_timestamp(row, "archived_at")?,
        labels: column(row, "labels")?,
        workflow_slug: slug,
        workflow_name: setting(&settings, "workflow_name")
            .map(str::to_owned)
            .or(workflow),
        graph_name: setting(&settings, "graph_name").map(str::to_owned),
        node_count,
        edge_count,
        automation: None,
        created_by: column(row, "started_by")?,
        repository_origin_url: repository_of(context.as_ref()),
        goal: goal_of(context.as_ref()),
        created_at: timestamp(column(row, "created_at")?)?,
        started_at: Some(timestamp(column(row, "started_at")?)?),
        last_event_at: optional_timestamp(row, "last_event_at")?,
        completed_at: optional_timestamp(row, "finished_at")?,
        lifecycle_error: None,
    })
}

fn timestamp(value: DateTime<Utc>) -> Result<Timestamp, StoreError> {
    Timestamp::from_microsecond(value.timestamp_micros()).map_err(|_| StoreError::Database)
}

fn flow_status(value: &str) -> Result<RunStatus, StoreError> {
    match value {
        "running" => Ok(RunStatus::Running),
        "waiting-budget" => Ok(RunStatus::WaitingBudget),
        "success" => Ok(RunStatus::Succeeded),
        "failed" => Ok(RunStatus::Failed(FailureReason::WorkflowError)),
        "cancelled" => Ok(RunStatus::Failed(FailureReason::Cancelled)),
        "halted" => Ok(RunStatus::Failed(FailureReason::Terminated)),
        _ => Err(StoreError::Database),
    }
}

fn map_error(error: ApiRunError) -> StoreError {
    match error {
        ApiRunError::NotFound => StoreError::NotFound,
        ApiRunError::HasChildren => StoreError::HasChildren,
        ApiRunError::Cycle => StoreError::Cycle,
        ApiRunError::Invalid("parent") => StoreError::SelfParent,
        ApiRunError::Active => StoreError::Active(RunStatus::Running),
        ApiRunError::Budget => StoreError::Budget,
        ApiRunError::Contended => StoreError::Contended,
        _ => StoreError::Database,
    }
}

const SELECT: &str = "SELECT m.run_id, m.title, m.parent_run, m.archived_at, m.labels,
    m.settings, m.started_by, m.workflow, m.context, m.created_at,
    f.status, f.created_at AS started_at, f.finished_at, g.source AS graph_source,
    (SELECT max(r.recorded_at) FROM flow.record r WHERE r.run_id = f.run_id) AS last_event_at,
    (SELECT count(*) FROM public.scarlett_api_runs c
      WHERE c.org = m.org AND c.project_id = m.project_id AND c.parent_run = m.run_id) AS children
  FROM public.scarlett_api_runs m
  JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id
  JOIN flow.graph g ON g.digest = f.graph_digest";

fn push_filters<'a>(
    builder: &mut QueryBuilder<'a, Postgres>,
    scope: &'a Scope,
    query: &'a ListQuery,
) {
    builder.push(" WHERE m.org = ").push_bind(scope.org());
    builder
        .push(" AND m.project_id = ")
        .push_bind(scope.project().to_string());
    if let Some(parent) = query.parent_id {
        builder
            .push(" AND m.parent_run = ")
            .push_bind(PgRunStore::uuid(parent));
    }
    if query.columns.is_empty() {
        if !query.include_archived {
            builder.push(" AND m.archived_at IS NULL");
        }
        return;
    }
    let archived = query.columns.contains(&BoardColumn::Archived);
    let mut statuses = Vec::new();
    for column in &query.columns {
        match column {
            BoardColumn::Running => statuses.push("f.status IN ('running', 'waiting-budget')"),
            BoardColumn::Succeeded => statuses.push("f.status = 'success'"),
            BoardColumn::Failed => statuses.push("f.status IN ('failed', 'cancelled', 'halted')"),
            _ => {}
        }
    }
    let mut visibility = Vec::new();
    if archived {
        visibility.push("(m.archived_at IS NOT NULL)".to_owned());
    }
    if !statuses.is_empty() {
        visibility.push(format!(
            "(m.archived_at IS NULL AND ({}))",
            statuses.join(" OR ")
        ));
    }
    if visibility.is_empty() {
        builder.push(" AND false");
        return;
    }
    builder.push(" AND (");
    builder.push(visibility.join(" OR "));
    builder.push(")");
}

fn sort_expression(sort: Sort) -> &'static str {
    match sort {
        Sort::CreatedAt | Sort::UpdatedAt => "m.created_at",
        Sort::Status => {
            "CASE WHEN m.archived_at IS NOT NULL THEN 7
            WHEN f.status IN ('running', 'waiting-budget') THEN 3 WHEN f.status = 'success' THEN 5 ELSE 6 END"
        }
        Sort::Elapsed => {
            "EXTRACT(EPOCH FROM (COALESCE(f.finished_at, clock_timestamp()) - f.created_at))"
        }
        Sort::Repo => {
            "lower(COALESCE(m.context->>'repository_origin_url', m.context->>'origin_url', ''))"
        }
        Sort::Title => "lower(btrim(m.title))",
        Sort::Workflow => "lower(COALESCE(m.workflow, ''))",
        Sort::Changes | Sort::Size => "0",
    }
}

#[async_trait]
impl RunStore for PgRunStore {
    async fn list(&self, scope: &Scope, query: &ListQuery) -> Result<ListPage, StoreError> {
        let mut count = QueryBuilder::<Postgres>::new(
            "SELECT count(*) FROM public.scarlett_api_runs m JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id",
        );
        push_filters(&mut count, scope, query);
        let total = count
            .build_query_scalar::<i64>()
            .fetch_one(&self.pool)
            .await
            .map_err(|_| StoreError::Database)?;
        let mut rows = QueryBuilder::<Postgres>::new(SELECT);
        push_filters(&mut rows, scope, query);
        rows.push(" ORDER BY ");
        rows.push(sort_expression(query.sort));
        rows.push(match query.direction {
            Direction::Asc => " ASC",
            Direction::Desc => " DESC",
        });
        rows.push(", m.run_id DESC LIMIT ");
        rows.push_bind(i64::from(query.limit));
        rows.push(" OFFSET ");
        rows.push_bind(i64::from(query.offset));
        let rows = rows
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(|_| StoreError::Database)?;
        let mut runs = rows
            .iter()
            .map(|row| self.row_view(row))
            .collect::<Result<Vec<_>, _>>()?;
        self.enrich(scope, &mut runs).await?;
        Ok(ListPage {
            runs,
            total: u64::try_from(total).map_err(|_| StoreError::Database)?,
        })
    }

    async fn get(&self, scope: &Scope, id: RunId) -> Result<RunView, StoreError> {
        let row = self.get_row(scope, id).await?;
        self.found(scope, &row).await
    }

    async fn resolve(&self, scope: &Scope, selector: &str) -> Result<Resolution, StoreError> {
        if let Some((low, high)) = RunId::prefix_range(selector) {
            let mut rows = QueryBuilder::<Postgres>::new(SELECT);
            rows.push(" WHERE m.org = ").push_bind(scope.org());
            rows.push(" AND m.project_id = ")
                .push_bind(scope.project().to_string());
            rows.push(" AND m.run_id BETWEEN ")
                .push_bind(Self::uuid(low))
                .push(" AND ")
                .push_bind(Self::uuid(high));
            rows.push(" ORDER BY m.created_at DESC, m.run_id DESC LIMIT 10");
            let matches = rows
                .build()
                .fetch_all(&self.pool)
                .await
                .map_err(|_| StoreError::Database)?;
            if matches.len() == 1 {
                let Some(row) = matches.first() else {
                    return Err(StoreError::Database);
                };
                return Ok(Resolution::Found(Box::new(self.found(scope, row).await?)));
            }
            if !matches.is_empty() {
                let mut count = QueryBuilder::<Postgres>::new(
                    "SELECT count(*) FROM public.scarlett_api_runs m WHERE m.org = ",
                );
                count.push_bind(scope.org());
                count
                    .push(" AND m.project_id = ")
                    .push_bind(scope.project().to_string());
                count
                    .push(" AND m.run_id BETWEEN ")
                    .push_bind(Self::uuid(low))
                    .push(" AND ")
                    .push_bind(Self::uuid(high));
                let total = count
                    .build_query_scalar::<i64>()
                    .fetch_one(&self.pool)
                    .await
                    .map_err(|_| StoreError::Database)?;
                let mut first = Vec::with_capacity(matches.len());
                for row in &matches {
                    first.push(Identity {
                        id: RunId::from_u128(
                            row.try_get::<Uuid, _>("run_id")
                                .map_err(|_| StoreError::Database)?
                                .as_u128(),
                        ),
                        workflow_slug: row
                            .try_get::<Option<String>, _>("workflow")
                            .map_err(|_| StoreError::Database)?,
                        workflow_name: row
                            .try_get::<Option<String>, _>("workflow")
                            .map_err(|_| StoreError::Database)?,
                        repository_origin_url: repository_of(
                            row.try_get::<Option<Value>, _>("context")
                                .map_err(|_| StoreError::Database)?
                                .as_ref(),
                        ),
                    });
                }
                return Ok(Resolution::Ambiguous {
                    total: u64::try_from(total).map_err(|_| StoreError::Database)?,
                    first,
                });
            }
        }
        for exact in [true, false] {
            let mut rows = QueryBuilder::<Postgres>::new(SELECT);
            rows.push(" WHERE m.org = ").push_bind(scope.org());
            rows.push(" AND m.project_id = ")
                .push_bind(scope.project().to_string());
            rows.push(" AND m.workflow IS NOT NULL AND ");
            if exact {
                rows.push("(lower(m.workflow) = lower(");
                rows.push_bind(selector);
                rows.push(") OR regexp_replace(lower(m.workflow), '[-_]+', '', 'g') = regexp_replace(lower(");
                rows.push_bind(selector);
                rows.push("), '[-_]+', '', 'g'))");
            } else {
                rows.push("position(lower(");
                rows.push_bind(selector);
                rows.push(") in lower(m.workflow)) > 0");
            }
            rows.push(" ORDER BY m.created_at DESC, m.run_id DESC LIMIT 1");
            let found = rows
                .build()
                .fetch_optional(&self.pool)
                .await
                .map_err(|_| StoreError::Database)?;
            if let Some(row) = found {
                return Ok(Resolution::Found(Box::new(self.found(scope, &row).await?)));
            }
        }
        Ok(Resolution::Missing)
    }

    async fn set_title(
        &self,
        scope: &Scope,
        id: RunId,
        title: &str,
    ) -> Result<RunView, StoreError> {
        api_runs::set_title(
            &self.pool,
            &Self::runtime_scope(scope)?,
            Self::uuid(id),
            title,
        )
        .await
        .map_err(map_error)?;
        self.get(scope, id).await
    }

    async fn link_parent(
        &self,
        scope: &Scope,
        id: RunId,
        parent: RunId,
    ) -> Result<RunView, StoreError> {
        self.get_runtime(scope, id).await?;
        if id == parent {
            return Err(StoreError::SelfParent);
        }
        self.get_runtime(scope, parent).await.map_err(|error| {
            if error == StoreError::NotFound {
                StoreError::ParentNotFound
            } else {
                error
            }
        })?;
        api_runs::link_parent(
            &self.pool,
            &Self::runtime_scope(scope)?,
            Self::uuid(id),
            Self::uuid(parent),
        )
        .await
        .map_err(|error| match error {
            ApiRunError::NotFound => StoreError::ParentNotFound,
            other => map_error(other),
        })?;
        self.get(scope, id).await
    }

    async fn unlink_parent(&self, scope: &Scope, id: RunId) -> Result<RunView, StoreError> {
        api_runs::unlink_parent(&self.pool, &Self::runtime_scope(scope)?, Self::uuid(id))
            .await
            .map_err(map_error)?;
        self.get(scope, id).await
    }

    async fn archive(
        &self,
        scope: &Scope,
        id: RunId,
    ) -> Result<(ArchiveOutcome, RunView), StoreError> {
        match api_runs::archive(&self.pool, &Self::runtime_scope(scope)?, Self::uuid(id)).await {
            Ok(transition) => {
                let outcome = if transition.changed {
                    ArchiveOutcome::Archived
                } else {
                    ArchiveOutcome::AlreadyArchived
                };
                Ok((outcome, self.get(scope, id).await?))
            }
            Err(ApiRunError::Active) => {
                Err(StoreError::Active(self.get(scope, id).await?.run.status))
            }
            Err(error) => Err(map_error(error)),
        }
    }

    async fn unarchive(
        &self,
        scope: &Scope,
        id: RunId,
    ) -> Result<(ArchiveOutcome, RunView), StoreError> {
        match api_runs::unarchive(&self.pool, &Self::runtime_scope(scope)?, Self::uuid(id)).await {
            Ok(transition) => {
                let outcome = if transition.changed {
                    ArchiveOutcome::Unarchived
                } else {
                    ArchiveOutcome::NotArchived
                };
                Ok((outcome, self.get(scope, id).await?))
            }
            Err(ApiRunError::Active) => {
                Err(StoreError::Active(self.get(scope, id).await?.run.status))
            }
            Err(error) => Err(map_error(error)),
        }
    }

    async fn delete(&self, scope: &Scope, id: RunId, force: bool) -> Result<Deletion, StoreError> {
        let runtime_scope = Self::runtime_scope(scope)?;
        let run_uuid = Self::uuid(id);
        let project_id = Uuid::parse_str(runtime_scope.project()).map_err(|_| StoreError::Database)?;
        let project_scope = ProjectScope::new(scope.org(), project_id);
        match api_runs::delete_with_hooks(
            &self.pool,
            &runtime_scope,
            run_uuid,
            force,
            &[&SandboxDeleteHook],
        )
        .await
        {
            Ok(api_runs::Deletion::Deleted) => {
                match self.cleanup.process_run(&project_scope, run_uuid).await {
                    Ok(CleanupOutcome::Complete) => Ok(Deletion::Deleted),
                    Ok(CleanupOutcome::Pending) => Err(StoreError::CleanupPending),
                    Err(_) => Err(StoreError::CleanupPending),
                }
            }
            Ok(api_runs::Deletion::AlreadyAbsent) => {
                let mut tx = self.pool.begin().await.map_err(|_| StoreError::Database)?;
                RemoteCleanup::request(&mut tx, &runtime_scope, run_uuid)
                    .await
                    .map_err(map_error)?;
                tx.commit().await.map_err(|_| StoreError::Database)?;
                match self.cleanup.process_run(&project_scope, run_uuid).await {
                    Ok(CleanupOutcome::Pending) | Err(_) => Err(StoreError::CleanupPending),
                    Ok(CleanupOutcome::Complete) => Ok(Deletion::AlreadyAbsent),
                }
            }
            Ok(api_runs::Deletion::Releasing) => Err(StoreError::Releasing),
            Err(error) => Err(map_error(error)),
        }
    }

    async fn settings(&self, scope: &Scope, id: RunId) -> Result<Settings, StoreError> {
        let settings = api_runs::settings(&self.pool, &Self::runtime_scope(scope)?, Self::uuid(id))
            .await
            .map_err(map_error)?;
        Ok(Settings::Stored(settings))
    }
}
