use std::future::Future;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use jiff::Timestamp;
use scarlett_runtime::api_runs::{self, ApiRunError};
use serde_json::Value;
use sqlx::{PgPool, Postgres, QueryBuilder, Row, postgres::PgRow};
use uuid::Uuid;

use super::access::Scope;
use super::codec::RunId;
use super::port::{
    ArchiveOutcome, BoardColumn, Deletion, Direction, Identity, ListPage, ListQuery, Resolution,
    RunStore, RunView, Settings, Sort, StoreError,
};
use super::shape::{FailureReason, RunRecord, RunStatus};
use crate::units::fabro_sandboxes_cleanup::{CleanupOutcome, RemoteCleanup};
use crate::units::fabro_sandboxes_driver::DriverProviders;
use crate::units::parity::ProjectScope;

#[cfg(test)]
#[path = "store/tests.rs"]
mod tests;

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

    async fn children(&self, scope: &Scope, id: RunId) -> Result<u64, StoreError> {
        let count = sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM public.scarlett_api_runs
             WHERE org = $1 AND project_id = $2 AND parent_run = $3",
        )
        .bind(scope.org())
        .bind(scope.project().to_string())
        .bind(Self::uuid(id))
        .fetch_one(&self.pool)
        .await
        .map_err(|_| StoreError::Database)?;
        u64::try_from(count).map_err(|_| StoreError::Database)
    }

    async fn view(&self, scope: &Scope, run: api_runs::Run) -> Result<RunView, StoreError> {
        let runtime_scope = Self::runtime_scope(scope)?;
        let timing = api_runs::timing(&self.pool, &runtime_scope, run.id)
            .await
            .map_err(map_error)?;
        let id = RunId::from_u128(run.id.as_u128());
        let context = run.context.as_ref();
        let goal = context
            .and_then(|context| context.get("goal"))
            .and_then(|goal| match goal {
                Value::String(goal) => Some(goal.clone()),
                Value::Object(goal) => goal.get("value").and_then(Value::as_str).map(str::to_owned),
                _ => None,
            })
            .unwrap_or_default();
        let repository_origin_url = context
            .and_then(|context| {
                context
                    .get("repository_origin_url")
                    .or_else(|| context.get("origin_url"))
            })
            .and_then(Value::as_str)
            .map(str::to_owned);
        let record = RunRecord {
            id,
            title: run.title,
            status: status(run.lifecycle),
            parent_id: run.parent.map(|parent| RunId::from_u128(parent.as_u128())),
            archived_at: run.archived_at.map(timestamp).transpose()?,
            labels: run.labels,
            workflow_slug: run.workflow.clone(),
            workflow_name: run.workflow.clone(),
            repository_origin_url,
            goal,
            created_at: timestamp(run.created_at)?,
            started_at: Some(timestamp(timing.started_at)?),
            completed_at: timing.finished_at.map(timestamp).transpose()?,
        };
        let children = self.children(scope, id).await?;
        Ok(RunView {
            run: record,
            children,
            observed_at: Timestamp::now(),
        })
    }

    async fn get_runtime(&self, scope: &Scope, id: RunId) -> Result<api_runs::Run, StoreError> {
        api_runs::get(&self.pool, &Self::runtime_scope(scope)?, Self::uuid(id))
            .await
            .map_err(map_error)
    }

    async fn row_view(&self, scope: &Scope, row: &PgRow) -> Result<RunView, StoreError> {
        let id = row
            .try_get::<Uuid, _>("run_id")
            .map_err(|_| StoreError::Database)?;
        let run_id = RunId::from_u128(id.as_u128());
        let workflow = row
            .try_get::<Option<String>, _>("workflow")
            .map_err(|_| StoreError::Database)?;
        let context = row
            .try_get::<Option<Value>, _>("context")
            .map_err(|_| StoreError::Database)?;
        let goal = context
            .as_ref()
            .and_then(|context| context.get("goal"))
            .and_then(|goal| match goal {
                Value::String(goal) => Some(goal.clone()),
                Value::Object(goal) => goal.get("value").and_then(Value::as_str).map(str::to_owned),
                _ => None,
            })
            .unwrap_or_default();
        let repository_origin_url = context
            .as_ref()
            .and_then(|context| {
                context
                    .get("repository_origin_url")
                    .or_else(|| context.get("origin_url"))
            })
            .and_then(Value::as_str)
            .map(str::to_owned);
        let status = row
            .try_get::<String, _>("status")
            .map_err(|_| StoreError::Database)?;
        let record = RunRecord {
            id: run_id,
            title: row.try_get("title").map_err(|_| StoreError::Database)?,
            status: flow_status(&status)?,
            parent_id: row
                .try_get::<Option<Uuid>, _>("parent_run")
                .map_err(|_| StoreError::Database)?
                .map(|parent| RunId::from_u128(parent.as_u128())),
            archived_at: row
                .try_get::<Option<DateTime<Utc>>, _>("archived_at")
                .map_err(|_| StoreError::Database)?
                .map(timestamp)
                .transpose()?,
            labels: row.try_get("labels").map_err(|_| StoreError::Database)?,
            workflow_slug: workflow.clone(),
            workflow_name: workflow.clone(),
            repository_origin_url,
            goal,
            created_at: timestamp(
                row.try_get("created_at")
                    .map_err(|_| StoreError::Database)?,
            )?,
            started_at: Some(timestamp(
                row.try_get("started_at")
                    .map_err(|_| StoreError::Database)?,
            )?),
            completed_at: row
                .try_get::<Option<DateTime<Utc>>, _>("finished_at")
                .map_err(|_| StoreError::Database)?
                .map(timestamp)
                .transpose()?,
        };
        let children = row
            .try_get::<i64, _>("children")
            .map_err(|_| StoreError::Database)?;
        Ok(RunView {
            run: record,
            children: u64::try_from(children).map_err(|_| StoreError::Database)?,
            observed_at: Timestamp::now(),
        })
    }
}

fn timestamp(value: DateTime<Utc>) -> Result<Timestamp, StoreError> {
    Timestamp::from_microsecond(value.timestamp_micros()).map_err(|_| StoreError::Database)
}

fn status(value: api_runs::RunStatus) -> RunStatus {
    match value {
        api_runs::RunStatus::Running => RunStatus::Running,
        api_runs::RunStatus::WaitingBudget => RunStatus::WaitingBudget,
        api_runs::RunStatus::Succeeded => RunStatus::Succeeded,
        api_runs::RunStatus::Failed(reason) => RunStatus::Failed(match reason {
            api_runs::FailureReason::WorkflowError => FailureReason::WorkflowError,
            api_runs::FailureReason::Cancelled => FailureReason::Cancelled,
            api_runs::FailureReason::Terminated => FailureReason::Terminated,
        }),
    }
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
    m.workflow, m.context, m.created_at, f.status, f.created_at AS started_at,
    f.finished_at,
    (SELECT count(*) FROM public.scarlett_api_runs c
      WHERE c.org = m.org AND c.project_id = m.project_id AND c.parent_run = m.run_id) AS children
  FROM public.scarlett_api_runs m
  JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id";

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
        let mut runs = Vec::with_capacity(rows.len());
        for row in &rows {
            runs.push(self.row_view(scope, row).await?);
        }
        Ok(ListPage {
            runs,
            total: u64::try_from(total).map_err(|_| StoreError::Database)?,
        })
    }

    async fn get(&self, scope: &Scope, id: RunId) -> Result<RunView, StoreError> {
        let run = self.get_runtime(scope, id).await?;
        self.view(scope, run).await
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
                return Ok(Resolution::Found(Box::new(
                    self.row_view(scope, &matches[0]).await?,
                )));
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
                        repository_origin_url: row
                            .try_get::<Option<Value>, _>("context")
                            .map_err(|_| StoreError::Database)?
                            .as_ref()
                            .and_then(|context| {
                                context
                                    .get("repository_origin_url")
                                    .or_else(|| context.get("origin_url"))
                            })
                            .and_then(Value::as_str)
                            .map(str::to_owned),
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
                return Ok(Resolution::Found(Box::new(
                    self.row_view(scope, &row).await?,
                )));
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
        let run = api_runs::set_title(
            &self.pool,
            &Self::runtime_scope(scope)?,
            Self::uuid(id),
            title,
        )
        .await
        .map_err(map_error)?;
        self.view(scope, run).await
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
        let run = api_runs::link_parent(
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
        self.view(scope, run).await
    }

    async fn unlink_parent(&self, scope: &Scope, id: RunId) -> Result<RunView, StoreError> {
        let run = api_runs::unlink_parent(&self.pool, &Self::runtime_scope(scope)?, Self::uuid(id))
            .await
            .map_err(map_error)?;
        self.view(scope, run).await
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
                Ok((outcome, self.view(scope, transition.run).await?))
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
                Ok((outcome, self.view(scope, transition.run).await?))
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
