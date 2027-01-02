use sqlx::PgConnection;
use uuid::Uuid;

use super::{ApiError, conflict, storage_error};
use crate::github_endpoint::GithubEndpoint;

pub(super) async fn verify(
    github: &GithubEndpoint,
    db: &mut PgConnection,
    binding: Uuid,
    (org, project): (&str, &str),
    run: &str,
    repository: &str,
    branch: &str,
    head: &str,
) -> Result<(), ApiError> {
    let remote: Option<String> = sqlx::query_scalar(
        "SELECT e.detail->>'repository' FROM scarlett.event e
         JOIN factory_open_runs o ON o.kickoff_id=e.run_id AND o.org_id=e.org_id
          AND o.factory_project_id=e.factory_project_id AND o.work_item_id=e.work_item_id
         JOIN factory_run_bindings r ON o.binding_id=r.id::text AND r.org_id=o.org_id
          AND r.factory_project_id=o.factory_project_id AND r.work_item_id=o.work_item_id
         WHERE r.id=$1 AND e.org_id=$2 AND e.factory_project_id=$3 AND e.run_id=$4
          AND e.idem_key=$5 AND e.kind='publish' AND e.detail->>'kind'='candidate_branch'
          AND e.detail->>'branch'=$6 AND e.detail->>'commit'=$7
          AND jsonb_typeof(e.detail->'repository')='string'",
    )
    .bind(binding).bind(org).bind(project).bind(run)
    .bind(scarlett_runtime::events::run::publish_key(run)).bind(branch).bind(head)
    .fetch_optional(db).await.map_err(storage_error)?;
    if remote.as_deref().and_then(|remote| github.repository(remote)) != Some(repository) {
        return Err(conflict("Candidate does not match the board run publication"));
    }
    Ok(())
}
