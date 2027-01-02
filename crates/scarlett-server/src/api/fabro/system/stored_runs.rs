use scarlett_runtime::flow::store::prune::{self, Pruned};
use sqlx::PgPool;
use uuid::Uuid;

use super::runs::StoreFuture;
use super::{
    Deletion, HostRunUsage, RequestScope, RunRecord, RunStore, SystemError, SystemRepairRunIssue,
    SystemRunCounts,
};

pub struct StoredRuns {
    pool: PgPool,
}

impl StoredRuns {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

fn store(error: sqlx::Error) -> SystemError {
    SystemError::Store(error.to_string())
}

impl RunStore for StoredRuns {
    fn counts<'a>(&'a self, scope: &'a RequestScope) -> StoreFuture<'a, SystemRunCounts> {
        Box::pin(async move {
            let counts = prune::project_run_counts(&self.pool, &scope.org_id, &scope.project_id)
                .await
                .map_err(store)?;
            Ok(SystemRunCounts {
                total: counts.total,
                active: counts.running,
                scheduler_slots_used: counts.running,
            })
        })
    }

    fn list<'a>(&'a self, scope: &'a RequestScope) -> StoreFuture<'a, Vec<RunRecord>> {
        Box::pin(async move {
            prune::project_runs(&self.pool, &scope.org_id, &scope.project_id)
                .await
                .map(|runs| runs.iter().map(RunRecord::from).collect())
                .map_err(store)
        })
    }

    fn host_usage(&self) -> StoreFuture<'_, HostRunUsage> {
        Box::pin(async move {
            let usage = prune::host_usage(&self.pool).await.map_err(store)?;
            Ok(HostRunUsage {
                database_bytes: usage.database_bytes.max(0).unsigned_abs(),
                finished_run_bytes: usage.finished_run_bytes.max(0).unsigned_abs(),
            })
        })
    }

    fn repair_issues<'a>(
        &'a self,
        scope: &'a RequestScope,
    ) -> StoreFuture<'a, Vec<SystemRepairRunIssue>> {
        Box::pin(async move {
            let runs = prune::project_runs(&self.pool, &scope.org_id, &scope.project_id)
                .await
                .map_err(store)?;
            let mut issues = Vec::new();
            for run in runs {
                let projection =
                    scarlett_runtime::flow::owner::inspect(&self.pool, &scope.project_id, run.id())
                        .await;
                let error = match projection {
                    Ok(report) => report
                        .get("history_error")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned),
                    Err(error) => Some(error.to_string()),
                };
                if let Some(error) = error {
                    issues.push(SystemRepairRunIssue {
                        run_id: run.id().to_string(),
                        created_at: run.created_at(),
                        error,
                    });
                }
            }
            Ok(issues)
        })
    }

    fn delete<'a>(&'a self, scope: &'a RequestScope, run_id: &'a str) -> StoreFuture<'a, Deletion> {
        Box::pin(async move {
            let run =
                Uuid::parse_str(run_id).map_err(|error| SystemError::Store(error.to_string()))?;
            let pruned = prune::prune_run(&self.pool, &scope.org_id, &scope.project_id, run)
                .await
                .map_err(store)?;
            Ok(match pruned {
                Pruned::Removed => Deletion::Removed,
                Pruned::Protected => Deletion::Protected,
                Pruned::Absent => Deletion::Absent,
            })
        })
    }
}
