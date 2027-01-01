use scarlett_runtime::api_runs::uuid_to_ulid;
use serde_json::{Value, json};
use sqlx::postgres::{PgPool, PgRow};
use sqlx::Row;
use uuid::Uuid;

use super::{BoxFuture, FabroError, RunRecords, Scope, timestamp};

pub(super) const MAX_RUNS: usize = 10_000;

pub struct StoredRuns(pub PgPool);

impl RunRecords for StoredRuns {
    fn run_usage(&self, _: Scope, _: Uuid) -> BoxFuture<Result<Option<Value>, FabroError>> {
        Box::pin(async { Err(FabroError::NotImplemented("retrieveRunUsage")) })
    }

    fn aggregate_usage(&self, _: Scope) -> BoxFuture<Result<Value, FabroError>> {
        Box::pin(async { Err(FabroError::NotImplemented("getAggregateUsage")) })
    }

    fn insight_runs(&self, scope: Scope) -> BoxFuture<Result<Vec<Value>, FabroError>> {
        let pool = self.0.clone();
        Box::pin(async move {
            let rows = sqlx::query(
                "SELECT m.run_id, m.workflow, f.status,
                        (extract(epoch FROM m.created_at) * 1000000)::bigint AS created_at,
                        extract(epoch FROM f.finished_at - m.created_at)::float8 AS duration_seconds
                 FROM public.scarlett_api_runs m
                 JOIN flow.run f ON f.run_id = m.run_id AND f.project_id = m.project_id
                 WHERE m.org = $1 AND m.project_id = $2
                 LIMIT $3",
            )
            .bind(scope.org_id)
            .bind(scope.project_id.to_string())
            .bind(MAX_RUNS as i64 + 1)
            .fetch_all(&pool)
            .await
            .map_err(read_error)?;
            if rows.len() > MAX_RUNS {
                return Err(FabroError::QueryRejected(format!(
                    "This project has more than {MAX_RUNS} runs, which is more than an insight query can read"
                )));
            }
            rows.iter().map(run).collect()
        })
    }
}

fn read_error(error: sqlx::Error) -> FabroError {
    let missing = error
        .as_database_error()
        .and_then(|found| found.code())
        .is_some_and(|code| matches!(code.as_ref(), "42P01" | "3F000"));
    if missing {
        FabroError::Unavailable("Run records are not installed on this server".into())
    } else {
        FabroError::Database(error)
    }
}

fn run(row: &PgRow) -> Result<Value, FabroError> {
    let stored: String = row.try_get("status")?;
    let status = match stored.as_str() {
        "running" => "running",
        "success" => "succeeded",
        "failed" | "cancelled" | "halted" => "failed",
        _ => return Err(FabroError::Internal(format!("unknown run status {stored}"))),
    };
    let created_at = jiff::Timestamp::from_microsecond(row.try_get("created_at")?)
        .map_err(|_| FabroError::Internal("a stored time is out of range".into()))?;
    Ok(json!({
        "id": uuid_to_ulid(row.try_get("run_id")?).to_string(),
        "workflow_name": row.try_get::<Option<String>, _>("workflow")?,
        "status": status,
        "duration_seconds": row.try_get::<Option<f64>, _>("duration_seconds")?,
        "created_at": timestamp(created_at),
    }))
}
