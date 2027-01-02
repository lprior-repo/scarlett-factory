use axum::extract::{DefaultBodyLimit, Path, State, rejection::JsonRejection};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};
use scarlett_runtime::run_api::pull_requests::{LinkRunPullRequestRequest, PullRequestData, PullRequestLinkResponse, PullRequestMeta, PullRequestResponse};
use scarlett_runtime::run_api::store::{LinkUrlError, PullRequestLink, PullRequestStore, RunScope};
use sqlx::PgPool;
use uuid::Uuid;

use super::runs::RunId;
use crate::units::ProjectReads;
use crate::units::contract::{ApiError, ProjectScope, RequestId};

mod github;
mod writes;
mod webhook;
#[cfg(test)]
mod tests;

pub(crate) fn router<S: Clone + Send + Sync + 'static>(pool: PgPool) -> Router<S> {
    Router::new()
        .merge(super::board_requests::router())
        .route("/api/v1/runs/{id}/pull_request", get(read).put(link).delete(unlink).post(writes::create))
        .route("/api/v1/runs/{id}/pull_request/merge", axum::routing::post(writes::merge))
        .route("/api/v1/runs/{id}/pull_request/close", axum::routing::post(writes::close))
        .route("/api/v1/runs/{id}/pull_request/creation", get(creation))
        .route("/api/v1/repos/github/{owner}/{name}", get(github::repository))
        .layer(DefaultBodyLimit::max(8192))
        .route("/api/v1/webhooks/github", axum::routing::post(webhook::receive).layer(DefaultBodyLimit::max(1_048_576)))
        .with_state(PullRequestStore::new(pool))
}

fn internal(_: impl std::fmt::Display) -> ApiError {
    ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "Pull request storage failed")
}

fn finish(id: RequestId, result: Result<impl IntoResponse, ApiError>) -> Response {
    match result {
        Ok(value) => value.into_response(),
        Err(error) => error.encode_run_api(Some(id)),
    }
}

async fn run(store: &PullRequestStore, scope: &ProjectScope, id: String) -> Result<RunScope, ApiError> {
    let parsed = id.parse::<RunId>().map_err(|_| ApiError::bad_request("Invalid run id."))?;
    let run_id = Uuid::from_u128(parsed.as_u128());
    let project_id = scope.project_id().to_string();
    let exists = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM public.scarlett_api_runs WHERE org=$1 AND project_id=$2 AND run_id=$3)",
    )
    .bind(scope.org_id()).bind(&project_id).bind(run_id)
    .fetch_one(store.pool()).await.map_err(internal)?;
    if !exists {
        return Err(ApiError::not_found("Run not found."));
    }
    Ok(RunScope { org_id: scope.org_id().to_owned(), project_id, run_id, external_id: id })
}

fn no_link(scope: &RunScope) -> ApiError {
    ApiError::with_code(
        StatusCode::NOT_FOUND,
        format!("No pull request found in store. Create one first with: run_api pr create {}", scope.external_id),
        "no_stored_record",
    )
}

fn parse_link(url: &str) -> Result<PullRequestLink, ApiError> {
    let link = PullRequestLink::from_github_url(url).map_err(|error| match error {
        LinkUrlError::Invalid(detail) => ApiError::with_code(StatusCode::BAD_REQUEST, detail, "invalid_pull_request_url"),
        LinkUrlError::UnsupportedProvider(detail) => ApiError::with_code(StatusCode::BAD_REQUEST, detail, "unsupported_pull_request_provider"),
    })?;
    if !github::valid_slug(&link.owner, &link.repo) || link.number == 0 || i64::try_from(link.number).is_err() {
        return Err(ApiError::with_code(StatusCode::BAD_REQUEST, "Invalid pull request URL.", "invalid_pull_request_url"));
    }
    Ok(link)
}

async fn link(
    State(store): State<PullRequestStore>, Extension(scope): Extension<ProjectScope>,
    Extension(request): Extension<RequestId>, Path(id): Path<String>,
    body: Result<Json<LinkRunPullRequestRequest>, JsonRejection>,
) -> Response {
    finish(request, async {
        let Json(body) = body.map_err(|error| ApiError::new(
            if error.status() == StatusCode::PAYLOAD_TOO_LARGE { error.status() } else { StatusCode::BAD_REQUEST },
            "Expected a pull request URL in html_url.",
        ))?;
        let link = parse_link(&body.html_url)?;
        let run = run(&store, &scope, id).await?;
        store.link_replace(&run, &link, jiff::Timestamp::now()).await.map_err(internal)?;
        Ok(Json(link))
    }.await)
}

async fn unlink(
    State(store): State<PullRequestStore>, Extension(scope): Extension<ProjectScope>,
    Extension(request): Extension<RequestId>, Path(id): Path<String>,
) -> Response {
    finish(request, async {
        let run = run(&store, &scope, id).await?;
        let link = store.unlink(&run).await.map_err(internal)?.ok_or_else(|| no_link(&run))?;
        Ok(Json(link))
    }.await)
}

async fn creation(
    Extension(projects): Extension<ProjectReads>, Extension(principal): Extension<crate::units::contract::ApiPrincipal>,
    State(store): State<PullRequestStore>, Extension(scope): Extension<ProjectScope>,
    Extension(request): Extension<RequestId>, Path(id): Path<String>,
) -> Response {
    finish(request, async {
        let run = run(&store, &scope, id).await?;
        let creation = store.creation(&run).await.map_err(internal)?.ok_or_else(|| ApiError::with_code(
            StatusCode::NOT_FOUND, "No explicit pull request creation was requested for this run.", "no_pull_request_creation",
        ))?;
        if principal.require_user().is_ok() {
            writes::recover(projects,scope,run,&creation,principal.user_id()).await?;
        }
        Ok(Json(creation))
    }.await)
}

async fn read(
    State(store): State<PullRequestStore>, Extension(scope): Extension<ProjectScope>,
    Extension(request): Extension<RequestId>, Path(id): Path<String>,
    Extension(projects): Extension<ProjectReads>,
) -> Response {
    finish(request, async {
        let run = run(&store, &scope, id).await?;
        let link = store.link(&run).await.map_err(internal)?.ok_or_else(|| no_link(&run))?;
        let (details, reason) = match github::details(&projects, &scope, &link).await {
            Ok(details) => (Some(details), None),
            Err(reason) => (None, Some(reason.to_owned())),
        };
        Ok(Json(PullRequestResponse {
            meta: PullRequestMeta {
                details_status: if details.is_some() { "available" } else { "unavailable" }.to_owned(),
                details_unavailable_reason: reason,
            },
            data: PullRequestData { link: PullRequestLinkResponse::from(&link), details },
        }))
    }.await)
}
