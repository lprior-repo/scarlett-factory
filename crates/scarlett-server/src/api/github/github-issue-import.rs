use axum::extract::Request;
use serde::Deserialize;

use super::*;
use crate::units::intake_catalog::IntakeCaller;
use crate::units::intake_reads::github::repository;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Import {
    source_id: String,
    number: u64,
}

#[derive(Debug, thiserror::Error)]
enum ImportError {
    #[error("source_not_found")]
    Source,
    #[error("issue_not_found")]
    Issue,
    #[error("github_fetch_failed")]
    Provider,
    #[error("issue_not_routed")]
    NotRouted,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Intake(#[from] OrderError),
}

impl ImportError {
    fn status(&self) -> StatusCode {
        match self {
            Self::Source | Self::Issue => StatusCode::NOT_FOUND,
            Self::Provider => StatusCode::BAD_GATEWAY,
            Self::NotRouted => StatusCode::UNPROCESSABLE_ENTITY,
            Self::Database(_) | Self::Intake(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
}

pub(in crate::units) async fn import_github_issue(
    storage: &ProjectReads, feed: &Feed, caller: &IntakeCaller, request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let json = |status, value| native_json(status, value, &parts.headers);
    let Some(project) = caller.project() else {
        return json(StatusCode::BAD_REQUEST, json!({"error":"project_required"}));
    };
    let Ok(bytes) = to_bytes(body, 4096).await else {
        return json(StatusCode::PAYLOAD_TOO_LARGE, json!({"error":"request_body_too_large"}));
    };
    let Ok(input) = serde_json::from_slice::<Import>(&bytes) else {
        return json(StatusCode::BAD_REQUEST, json!({"error":"invalid_issue_import"}));
    };
    if input.source_id.is_empty() || input.source_id.len() > 1024 || input.number == 0 {
        return json(StatusCode::BAD_REQUEST, json!({"error":"invalid_issue_import"}));
    }
    match import(storage, feed, caller, project, &input).await {
        Ok(()) => json(StatusCode::OK, json!({"imported":true})),
        Err(error) => {
            let status = error.status();
            let message = if status.is_server_error() && status != StatusCode::BAD_GATEWAY {
                tracing::error!(%error, "GitHub issue import failed");
                "intake_unavailable".to_owned()
            } else {
                error.to_string()
            };
            let detail = match error {
                ImportError::Provider => "GitHub did not return the requested issue.",
                ImportError::NotRouted => "No intake route placed this issue on the board.",
                ImportError::Source => "The repository is not selected for this project.",
                ImportError::Issue => "The requested open GitHub issue was not found.",
                ImportError::Database(_) | ImportError::Intake(_) => "Intake is unavailable.",
            };
            json(status, json!({"error":message,"message":detail}))
        }
    }
}

async fn import(
    storage: &ProjectReads, feed: &Feed, caller: &IntakeCaller, project: &str, input: &Import,
) -> Result<(), ImportError> {
    let pool = &storage.pool;
    let repo = repository(pool, caller, &input.source_id).await?.ok_or(ImportError::Source)?;
    if !github_issues::subscribed(pool, caller.org(), project, &repo.installation, &repo.external_id, &repo.slug).await? {
        return Err(ImportError::Source);
    }
    let installation = repo.installation_id().ok_or(ImportError::Provider)?;
    let repository_id = repo.external_id.parse::<u64>().ok().filter(|id| *id > 0)
        .ok_or(ImportError::Provider)?;
    let source_key = format!("github:{repository_id}:issue:{}", input.number);
    let source = Source::new("github-issue", &source_key);
    if has_card(pool, caller.org(), project, &source).await? {
        return Ok(());
    }
    let issue = fetch_issue(storage, caller.org(), repository_id, installation, input.number).await?;
    let parsed = super::backlog::event(issue, installation, repository_id, &repo.slug).ok_or(ImportError::Issue)?;
    let linked = [(caller.org().to_owned(), project.to_owned())];
    github_issues::opened(
        pool, storage.github_app.as_deref(), feed, &parsed, &repo.installation, &repo.external_id, &linked,
    ).await?;
    if has_card(pool, caller.org(), project, &source).await? {
        Ok(())
    } else {
        Err(ImportError::NotRouted)
    }
}

async fn has_card(pool: &PgPool, org: &str, project: &str, source: &Source<'_>) -> sqlx::Result<bool> {
    let mut connection = pool.acquire().await?;
    Ok(source.ownership(&mut connection, org, project).await? == SourceOwnership::Linked)
}

async fn fetch_issue(
    storage: &ProjectReads, org: &str, repository: u64, installation: u64, number: u64,
) -> Result<Value, ImportError> {
    let path = format!("/repositories/{repository}/issues/{number}");
    let response = storage.github_get(org, installation as f64, &path).await.ok_or(ImportError::Provider)?;
    if response.status() == StatusCode::NOT_FOUND {
        return Err(ImportError::Issue);
    }
    let response = response.error_for_status().map_err(|_| ImportError::Provider)?;
    let issue: Value = crate::units::github_collaborator::read_json(response).await.ok_or(ImportError::Provider)?;
    if issue["number"].as_u64() != Some(number) {
        return Err(ImportError::Provider);
    }
    Ok(issue)
}
