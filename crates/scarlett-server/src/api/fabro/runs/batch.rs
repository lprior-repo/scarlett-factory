use std::collections::HashSet;
use std::str::FromStr;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::access::{Capability, Scope};
use super::codec::RunId;
use super::error::{ApiError, ErrorResponseEntry, Failure};
use super::port::{ArchiveOutcome, Deletion};
use super::request::Call;
use super::shape::run_json;
use super::{ArchiveAction, RunsState, change_archive, delete_error};

const MAX_BATCH_RUN_IDS: usize = 250;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LifecycleRequest {
    run_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteRequest {
    run_ids: Vec<String>,
    #[serde(default)]
    force: bool,
}

#[derive(Serialize)]
struct Item {
    run_id: String,
    ok: bool,
    outcome: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    run: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<ErrorResponseEntry>,
}

#[derive(Serialize)]
struct Summary {
    requested: usize,
    succeeded: usize,
    failed: usize,
}

#[derive(Serialize)]
struct BatchBody {
    results: Vec<Item>,
    summary: Summary,
}

fn validate(run_ids: &[String]) -> Result<Vec<RunId>, ApiError> {
    if run_ids.is_empty() {
        return Err(ApiError::bad_request(
            "run_ids must contain at least one run ID.",
        ));
    }
    if run_ids.len() > MAX_BATCH_RUN_IDS {
        return Err(ApiError::bad_request(format!(
            "run_ids must contain no more than {MAX_BATCH_RUN_IDS} run IDs."
        )));
    }
    let mut seen = HashSet::with_capacity(run_ids.len());
    let mut ids = Vec::with_capacity(run_ids.len());
    for raw in run_ids {
        let id = RunId::from_str(raw).map_err(|_| {
            ApiError::bad_request(format!("run_ids contains invalid run ID: {raw}"))
        })?;
        if !seen.insert(id) {
            return Err(ApiError::bad_request(
                "run_ids must not contain duplicate IDs.",
            ));
        }
        ids.push(id);
    }
    Ok(ids)
}

fn respond(results: Vec<Item>) -> Response {
    let requested = results.len();
    let succeeded = results.iter().filter(|item| item.ok).count();
    let body = BatchBody {
        results,
        summary: Summary {
            requested,
            succeeded,
            failed: requested - succeeded,
        },
    };
    (StatusCode::OK, Json(body)).into_response()
}

fn succeeded(id: RunId, outcome: &'static str, run: Option<Value>) -> Item {
    Item {
        run_id: id.to_string(),
        ok: true,
        outcome,
        run,
        error: None,
    }
}

fn failed(id: RunId, error: ApiError) -> Item {
    let outcome = match error.status() {
        StatusCode::CONFLICT => "conflict",
        _ => "error",
    };
    Item {
        run_id: id.to_string(),
        ok: false,
        outcome,
        run: None,
        error: Some(error.into_response_entry()),
    }
}

async fn lifecycle_item(
    state: &RunsState,
    scope: &Scope,
    id: RunId,
    action: ArchiveAction,
) -> Item {
    match change_archive(state, scope, id, action).await {
        Ok((outcome, view)) => {
            let outcome = match outcome {
                ArchiveOutcome::Archived => "archived",
                ArchiveOutcome::AlreadyArchived => "already_archived",
                ArchiveOutcome::Unarchived => "unarchived",
                ArchiveOutcome::NotArchived => "not_archived",
            };
            succeeded(id, outcome, Some(run_json(&view)))
        }
        Err(error) => {
            let outcome = if error.status() == StatusCode::NOT_FOUND {
                "not_found"
            } else {
                "error"
            };
            let mut item = failed(id, error);
            item.outcome = if outcome == "not_found" && item.outcome == "error" {
                "not_found"
            } else {
                item.outcome
            };
            item
        }
    }
}

async fn lifecycle(
    state: &RunsState,
    mut call: Call,
    action: ArchiveAction,
) -> Result<Response, Failure> {
    let scope = call.admit(Capability::User).await?;
    let request: LifecycleRequest = call.json().await?;
    let ids = validate(&request.run_ids)?;
    let mut results = Vec::with_capacity(ids.len());
    for id in ids {
        results.push(lifecycle_item(state, &scope, id, action).await);
    }
    Ok(respond(results))
}

pub async fn archive(State(state): State<RunsState>, call: Call) -> Result<Response, Failure> {
    lifecycle(&state, call, ArchiveAction::Archive).await
}

pub async fn unarchive(State(state): State<RunsState>, call: Call) -> Result<Response, Failure> {
    lifecycle(&state, call, ArchiveAction::Unarchive).await
}

pub async fn delete(State(state): State<RunsState>, mut call: Call) -> Result<Response, Failure> {
    let scope = call.admit(Capability::User).await?;
    let request: DeleteRequest = call.json().await?;
    let ids = validate(&request.run_ids)?;
    let mut results = Vec::with_capacity(ids.len());
    for id in ids {
        results.push(match state.store.delete(&scope, id, request.force).await {
            Ok(Deletion::Deleted) => succeeded(id, "deleted", None),
            Ok(Deletion::AlreadyAbsent) => succeeded(id, "already_absent", None),
            Err(error) => failed(id, delete_error(id, error)),
        });
    }
    Ok(respond(results))
}
