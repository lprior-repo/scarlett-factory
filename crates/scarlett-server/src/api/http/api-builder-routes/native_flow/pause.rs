use super::{Extension, HeaderMap, Path, ProjectReads, Request, Response, Scope, StatusCode};
use super::{READ_TIMEOUT, authorize, failure, json, native_json, owner, private, read_error};
use axum::body::to_bytes;
use serde::Deserialize;
use sqlx::PgPool;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunControl {
    execution: i32,
}

pub(in super::super) async fn pause(
    Extension(storage): Extension<ProjectReads>,
    Path((project, run)): Path<(String, String)>,
    request: Request,
) -> Response {
    handle(&storage.pool, project, &run, request, true).await
}

pub(in super::super) async fn resume(
    Extension(storage): Extension<ProjectReads>,
    Path((project, run)): Path<(String, String)>,
    request: Request,
) -> Response {
    handle(&storage.pool, project, &run, request, false).await
}

async fn handle(pool: &PgPool, project: String, run: &str, request: Request, paused: bool) -> Response {
    let scope = match super::cancel::cancel_scope(&request, project, run) {
        Ok(scope) => scope,
        Err(response) => return private(response),
    };
    let auth = match super::request_auth::resolve_request_auth(&request) {
        Ok(auth) => auth,
        Err(_) => return private(failure(StatusCode::UNAUTHORIZED, "unauthorized", request.headers())),
    };
    let actor = match super::answer::request_actor(&request, auth.user_id) {
        Ok(actor) => actor,
        Err(response) => return private(response),
    };
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let response = match tokio::time::timeout(READ_TIMEOUT, to_bytes(body, 1024)).await {
        Ok(Ok(bytes)) => match serde_json::from_slice::<RunControl>(&bytes) {
            Ok(control) if control.execution >= 0 => {
                change(pool, &scope, control.execution, paused, &actor, headers).await
            }
            _ => failure(StatusCode::BAD_REQUEST, "Invalid run control body", headers),
        },
        _ => failure(StatusCode::BAD_REQUEST, "Invalid run control body", headers),
    };
    private(response)
}

async fn change(pool: &PgPool, scope: &Scope, execution: i32, paused: bool, actor: &scarlett_runtime::api_runs::control::Actor, headers: &HeaderMap) -> Response {
    let change = async {
        authorize(pool, scope).await?;
        owner::set_execution_paused(pool, &scope.project, scope.run, execution, paused, actor).await
    };
    use owner::HoldChange;
    match tokio::time::timeout(READ_TIMEOUT, change).await {
        Ok(Ok(HoldChange::Changed | HoldChange::Unchanged)) => {
            native_json(StatusCode::OK, json!({"paused": paused}), headers)
        }
        Ok(Ok(HoldChange::Ended)) => failure(StatusCode::CONFLICT, "Execution is stale or no longer active", headers),
        Ok(Ok(HoldChange::Missing)) => read_error(sqlx::Error::RowNotFound, headers),
        Ok(Err(error)) => read_error(error, headers),
        Err(_) => failure(StatusCode::SERVICE_UNAVAILABLE, "Flow control timed out", headers),
    }
}
