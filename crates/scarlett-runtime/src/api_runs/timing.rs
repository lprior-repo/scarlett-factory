use chrono::{DateTime, Utc};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::{ApiRunError, Scope};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunTiming {
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub workflow: Option<String>,
}

pub async fn timing(pool: &PgPool, scope: &Scope, run: Uuid) -> Result<RunTiming, ApiRunError> {
    let row = sqlx::query(
        "SELECT f.created_at, f.finished_at, m.workflow
         FROM flow.run f
         JOIN public.scarlett_api_runs m ON m.run_id = f.run_id AND m.project_id = f.project_id
         WHERE f.run_id = $1 AND f.project_id = $2 AND m.org = $3",
    )
    .bind(run)
    .bind(scope.project())
    .bind(scope.org())
    .fetch_optional(pool)
    .await?
    .ok_or(ApiRunError::NotFound)?;
    Ok(RunTiming {
        started_at: row.try_get("created_at")?,
        finished_at: row.try_get("finished_at")?,
        workflow: row.try_get("workflow")?,
    })
}
