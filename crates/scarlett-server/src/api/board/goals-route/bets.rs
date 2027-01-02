use axum::Extension;
use axum::body::to_bytes;
use axum::extract::{Path, Request, rejection::PathRejection};
use axum::http::StatusCode;
use axum::response::Response;
use scarlett_core::daily::reviews::RecordBetVerdict;
use scarlett_runtime::goals::record_bet_verdict;
use serde_json::json;

use super::{ProjectReads, goals_file, missing, native_json};
use super::super::contract::{PrincipalKind, authorize_request};

pub(in super::super) async fn record(Extension(storage): Extension<ProjectReads>, path: Result<Path<String>, PathRejection>, request: Request) -> Response {
    let headers = request.headers().clone();
    let error = |status, message| native_json(status, json!({"error": message}), &headers);
    let Ok(Path(id)) = path else { return missing(&headers) };
    let (principal, scope) = match authorize_request(&storage.pool, &request).await {
        Ok(pair) => pair,
        Err(err) => return error(err.status(), "Project authorization failed"),
    };
    if scope.org_id() != "local" || scope.project_id().to_string() != id.to_ascii_lowercase() { return missing(&headers); }
    if !matches!(principal.kind(), PrincipalKind::Local | PrincipalKind::Session { .. }) {
        return error(StatusCode::FORBIDDEN, "A human project owner must record the verdict");
    }
    let allowed = sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM public.projects WHERE org_id=$1 AND id=$2 AND created_by=$3)")
        .bind(scope.org_id()).bind(scope.project_id()).bind(principal.user_id()).fetch_one(&storage.pool).await;
    match allowed {
        Ok(true) => (),
        Ok(false) => return error(StatusCode::FORBIDDEN, "Only the project owner can record a verdict"),
        Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "Owner lookup failed"),
    }
    let Some(file) = goals_file() else { return missing(&headers) };
    let Ok(bytes) = to_bytes(request.into_body(), 2048).await else { return error(StatusCode::BAD_REQUEST, "Verdict body is unreadable or too large") };
    let Ok(input) = serde_json::from_slice::<RecordBetVerdict>(&bytes) else { return error(StatusCode::BAD_REQUEST, "Expected objectiveId, workItemId and verdict") };
    match record_bet_verdict(&storage.pool, &file, scope.org_id(), &scope.project_id().to_string(), principal.user_id(), &input).await {
        Ok(true) => native_json(StatusCode::OK, json!({"verdict": input.verdict}), &headers),
        Ok(false) => error(StatusCode::NOT_FOUND, "Goal or work item not found"),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "Could not record the verdict"),
    }
}
