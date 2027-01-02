use axum::Extension;
use axum::body::to_bytes;
use axum::extract::{Path, Request, rejection::PathRejection};
use axum::http::StatusCode;
use axum::response::Response;
use scarlett_runtime::goals::{RecordOutcomeSample, record_outcome_sample};
use serde_json::json;

use super::{ProjectReads, goals_file, missing, native_json};
use super::super::contract::authorize_request;

pub(in super::super) async fn record(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let headers = request.headers().clone();
    let error = |status, message| native_json(status, json!({"error": message}), &headers);
    let Ok(Path(id)) = path else { return missing(&headers) };
    let (_, scope) = match authorize_request(&storage.pool, &request).await {
        Ok(pair) => pair,
        Err(err) => return error(err.status(), "Project authorization failed"),
    };
    if scope.org_id() != "local" || scope.project_id().to_string() != id.to_ascii_lowercase() {
        return missing(&headers);
    }
    let Some(file) = goals_file() else { return missing(&headers) };
    let Ok(bytes) = to_bytes(request.into_body(), 2048).await else {
        return error(StatusCode::BAD_REQUEST, "Sample body is unreadable or too large");
    };
    let Ok(input) = serde_json::from_slice::<RecordOutcomeSample>(&bytes) else {
        return error(StatusCode::BAD_REQUEST, "Invalid outcome sample");
    };
    match record_outcome_sample(&storage.pool, &file, scope.org_id(), &scope.project_id().to_string(), &input).await {
        Ok(Some(sample)) => native_json(StatusCode::CREATED, json!(sample), &headers),
        Ok(None) => error(StatusCode::NOT_FOUND, "Goal or work item not found, or sample already exists"),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "Could not record outcome sample"),
    }
}
