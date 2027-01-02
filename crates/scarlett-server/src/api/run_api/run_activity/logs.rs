use crate::request_view::RequestView;
use axum::http::header;
use axum::response::Response;
use base64::Engine as _;
use scarlett_runtime::api_runs::blobs::{BlobHash, BlobStore};
use scarlett_runtime::api_runs::{self, stages};
use serde_json::json;
use std::str::FromStr;

use super::events::query;
use super::{Context, database, internal, json, redactor, run_id, runtime};
use crate::units::contract::ApiError;

const DEFAULT_LIMIT: usize = 64 * 1024;
const MAX_LIMIT: usize = 1024 * 1024;

pub(super) async fn run(
    request: RequestView<'_>,
    context: &Context,
    id: &str,
) -> Result<Response, ApiError> {
    let id = run_id(id)?;
    let scope = context.run_scope()?;
    api_runs::get(&context.pool, &scope, id)
        .await
        .map_err(runtime)?;
    let bytes = api_runs::run_logs::read(&context.pool, &scope, id)
        .await
        .map_err(database)?
        .ok_or_else(|| ApiError::not_found("Run log not available."))?;
    let text = String::from_utf8_lossy(&bytes);
    let changed = redactor(request.headers)
        .and_then(|redactor| redactor.bytes(text.as_bytes()))
        .map_or_else(
            || text.into_owned(),
            |bytes| String::from_utf8_lossy(&bytes).into_owned(),
        );
    Ok((
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        changed,
    )
        .into_response())
}

pub(super) async fn command(
    request: RequestView<'_>,
    context: &Context,
    id: &str,
    stage_id: &str,
) -> Result<Response, ApiError> {
    let id = run_id(id)?;
    let scope = context.run_scope()?;
    let (inline, reference, finished) = {
        let loaded = stages::load(&context.pool, &scope, id)
            .await
            .map_err(runtime)?
            .ok_or_else(|| ApiError::not_found("Run not found."))?;
        let stage = loaded
            .projection
            .stages
            .iter()
            .find(|stage| stage.id == stage_id)
            .ok_or_else(|| ApiError::not_found("Stage not found."))?;
        (
            inline_output(stage),
            blob_reference(stage).map(str::to_owned),
            stage.outcome.is_some(),
        )
    };
    let limit = number(request, "limit", DEFAULT_LIMIT)?;
    if limit == 0 {
        return Err(ApiError::bad_request("limit must be greater than 0"));
    }
    let limit = limit.min(MAX_LIMIT);
    let offset = number(request, "offset", 0)?;
    let (bytes, cas_ref) = match inline.as_deref() {
        Some(text) => (text.as_bytes().to_vec(), serde_json::Value::Null),
        None => match reference.as_deref() {
            Some(reference) => {
                let hash = BlobHash::from_str(reference)
                    .map_err(|_| internal("invalid stored output blob"))?;
                let bytes = BlobStore::new(context.pool.clone())
                    .read(
                        scarlett_runtime::api_runs::blobs::RunScope::new(
                            scope.org(),
                            scope.project(),
                            id,
                        ),
                        &hash,
                    )
                    .await
                    .map_err(internal)?
                    .unwrap_or_default();
                let bytes = serde_json::from_slice::<String>(&bytes)
                    .map(String::into_bytes)
                    .unwrap_or(bytes);
                (bytes, json!(format!("blob://sha256/{reference}")))
            }
            None => (Vec::new(), serde_json::Value::Null),
        },
    };
    let bytes = redact(request, bytes);
    let start = offset.min(bytes.len());
    let end = start.saturating_add(limit).min(bytes.len());
    Ok(json(json!({
        "offset": start,
        "next_offset": end,
        "total_bytes": bytes.len(),
        "bytes_base64": base64::engine::general_purpose::STANDARD.encode(&bytes[start..end]),
        "eof": inline.is_some() || !cas_ref.is_null() || finished,
        "cas_ref": cas_ref,
        "live_streaming": cas_ref.is_null() && !finished,
    })))
}

fn redact(request: RequestView<'_>, bytes: Vec<u8>) -> Vec<u8> {
    redactor(request.headers)
        .and_then(|redactor| redactor.bytes(&bytes))
        .map_or(bytes, |redacted| redacted.to_vec())
}

fn inline_output(stage: &stages::Stage) -> Option<String> {
    if stage.handler == "command" {
        let (stdout, stderr) = stages::command_output(stage)?;
        return Some(format!("{stdout}{stderr}"));
    }
    stage
        .outcome
        .as_ref()
        .and_then(|outcome| outcome.output.as_str())
        .filter(|output| !output.starts_with("blob://sha256/"))
        .map(str::to_owned)
}

fn blob_reference(stage: &stages::Stage) -> Option<&str> {
    stage
        .outcome
        .as_ref()?
        .output
        .as_str()?
        .strip_prefix("blob://sha256/")
}

fn number(request: RequestView<'_>, name: &str, default: usize) -> Result<usize, ApiError> {
    match query(request, name) {
        Some(value) => value
            .parse::<usize>()
            .map_err(|_| ApiError::bad_request(format!("{name} must be a non-negative integer"))),
        None => Ok(default),
    }
}

use axum::response::IntoResponse;
