use axum::Extension;
use axum::body::to_bytes;
use axum::extract::{Path, Query, Request, rejection::PathRejection};
use axum::http::StatusCode;
use axum::response::Response;
use scarlett_runtime::goals::{GoalReadError, RecordOutcomeSample, outcome_samples, record_finished_check, record_outcome_sample};
use serde::Deserialize;
use serde_json::json;

use super::{ProjectReads, goals_file, missing, native_json};
use super::super::contract::authorize_request;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in super::super) struct SampleQuery { work_item_id: String }

pub(in super::super) async fn list(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    query: Result<Query<SampleQuery>, axum::extract::rejection::QueryRejection>,
    request: Request,
) -> Response {
    let headers = request.headers().clone();
    let Ok(Path(id)) = path else { return missing(&headers) };
    let (_, scope) = match authorize_request(&storage.pool, &request).await {
        Ok(pair) => pair,
        Err(err) => return native_json(err.status(), json!({"error":"Project authorization failed"}), &headers),
    };
    if scope.org_id() != "local" || scope.project_id().to_string() != id.to_ascii_lowercase() { return missing(&headers); }
    let Ok(Query(query)) = query else { return native_json(StatusCode::BAD_REQUEST, json!({"error":"Expected workItemId"}), &headers) };
    if query.work_item_id.is_empty() || query.work_item_id.len() > 256 { return native_json(StatusCode::BAD_REQUEST, json!({"error":"Invalid work item"}), &headers); }
    match outcome_samples(&storage.pool, scope.org_id(), &scope.project_id().to_string(), &query.work_item_id).await {
        Ok(samples) => native_json(StatusCode::OK, json!({"samples":samples}), &headers),
        Err(_) => native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Could not read outcome samples"}), &headers),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct HistoricalBenchmark {
    check_id: uuid::Uuid,
    expected_delta: f64,
    budget_met: bool,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum OutcomeWrite {
    Sample(RecordOutcomeSample),
    Benchmark(HistoricalBenchmark),
}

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
    let Ok(input) = serde_json::from_slice::<OutcomeWrite>(&bytes) else {
        return error(StatusCode::BAD_REQUEST, "Invalid outcome sample");
    };
    let project = scope.project_id().to_string();
    let sample = match input {
        OutcomeWrite::Sample(input) => record_outcome_sample(&storage.pool, &file, scope.org_id(), &project, &input).await,
        OutcomeWrite::Benchmark(input) => record_finished_check(&storage.pool, &file, scope.org_id(), &project,
            input.check_id, input.expected_delta, input.budget_met).await,
    };
    match sample {
        Ok(Some(sample)) => native_json(StatusCode::CREATED, json!(sample), &headers),
        Ok(None) => error(StatusCode::NOT_FOUND, "Goal or work item not found, or sample already exists"),
        Err(GoalReadError::InvalidOutcomeComparison) => error(StatusCode::CONFLICT, "Outcome comparison conflicts with stored evidence"),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, "Could not record outcome sample"),
    }
}
