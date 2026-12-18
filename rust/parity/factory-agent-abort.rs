#![forbid(unsafe_code)]

use axum::body::{HttpBody, to_bytes};
use axum::extract::{Extension, Path, Request};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};

use super::factory_mastra_api_agent_subscribe::{self as runs, ThreadRunError};
use super::factory_request_auth::resolve_request_auth;
use super::{ProjectReads, native_json};
const BODY_LIMIT: usize = 1024 * 1024;

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    Path(params): Path<std::collections::HashMap<String, String>>,
    request: Request,
) -> Response {
    let Ok(auth) = resolve_request_auth(&request) else {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    };
    let (parts, body) = request.into_parts();
    let headers = parts.headers;
    let Some(agent_id) = params.get("agent_id").map(String::as_str) else {
        return not_found(&headers);
    };
    if !super::factory_mastra_api_agents::agent_is_registered(agent_id) {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":format!("Agent with id {agent_id} not found")}),
            &headers,
        );
    }
    if let Some(run_id) = params.get("run_id") {
        return match runs::abort_run(runs::storage_instance_id(&storage), agent_id, run_id).await {
            Ok(aborted) => native_json(StatusCode::OK, json!({"aborted":aborted}), &headers),
            Err(ThreadRunError::NoActiveRun) => {
                match super::factory_agent_lifecycle_runtime::status(
                    &storage.pool,
                    agent_id,
                    run_id,
                    &auth.user_id,
                )
                .await
                {
                    Ok(Some(status)) if status != "running" => {
                        native_json(StatusCode::OK, json!({"aborted":false}), &headers)
                    }
                    Ok(_) => native_json(
                        StatusCode::NOT_FOUND,
                        json!({"error":"Run not found"}),
                        &headers,
                    ),
                    Err(error) => {
                        tracing::warn!(%error, "Agent abort journal lookup failed");
                        native_json(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            json!({"error":"Internal server error"}),
                            &headers,
                        )
                    }
                }
            }
            Err(error) => error_response(error, &headers),
        };
    }
    if body
        .size_hint()
        .upper()
        .is_some_and(|size| size > BODY_LIMIT as u64)
    {
        return body_too_large(&headers);
    }
    let bytes = match to_bytes(body, BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => return body_too_large(&headers),
    };
    let input = if bytes.is_empty() {
        Value::Object(Default::default())
    } else {
        match serde_json::from_slice::<Value>(&bytes) {
            Ok(value) => value,
            Err(_) => return invalid(&headers, "body", "Invalid JSON"),
        }
    };
    let Some(object) = input.as_object() else {
        return invalid(&headers, "body", "Expected object");
    };
    let thread_id = match object.get("threadId") {
        Some(Value::String(value)) if !value.is_empty() => value.as_str(),
        Some(Value::String(_)) => return invalid(&headers, "threadId", "threadId is required"),
        Some(_) => return invalid(&headers, "threadId", "Expected string"),
        None => return invalid(&headers, "threadId", "threadId is required"),
    };
    let resource_id = match object.get("resourceId") {
        None => None,
        Some(Value::String(value)) => Some(value.as_str()),
        Some(_) => return invalid(&headers, "resourceId", "Expected string"),
    };
    let expected_run_id = match object.get("expectedRunId") {
        None => None,
        Some(Value::String(value)) => Some(value.as_str()),
        Some(_) => return invalid(&headers, "expectedRunId", "Expected string"),
    };
    let clear_pending = match object.get("clearPendingSignals") {
        None => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return invalid(&headers, "clearPendingSignals", "Expected boolean"),
    };
    let thread =
        match mastra_pg::memory_threads::get_thread_by_id(&storage.pool, thread_id, None).await {
            Ok(Some(thread)) => thread,
            Ok(None) => {
                return native_json(
                    StatusCode::NOT_FOUND,
                    json!({"error":"Thread not found"}),
                    &headers,
                );
            }
            Err(error) => {
                tracing::warn!(%error, "Agent abort thread lookup failed");
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Internal server error"}),
                    &headers,
                );
            }
        };
    if resource_id.is_some_and(|resource| resource != thread.resource_id) {
        return native_json(
            StatusCode::FORBIDDEN,
            json!({"error":"Access denied: thread belongs to a different resource"}),
            &headers,
        );
    }
    let resource = &thread.resource_id;
    match super::factory_session_reads::reaches_resource(
        &storage.pool,
        resource,
        storage.integrations,
    )
    .await
    {
        Ok(true) => {}
        Ok(false) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Thread not found"}),
                &headers,
            );
        }
        Err(error) => {
            tracing::error!(%error,"Thread authorization failed");
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal server error"}),
                &headers,
            );
        }
    }
    match runs::abort_thread(
        runs::storage_instance_id(&storage),
        agent_id,
        Some(resource),
        thread_id,
        expected_run_id,
        clear_pending,
    )
    .await
    {
        Ok(aborted) => native_json(StatusCode::OK, json!({"aborted":aborted}), &headers),
        Err(error) => error_response(error, &headers),
    }
}

fn error_response(error: ThreadRunError, headers: &HeaderMap) -> Response {
    match error {
        ThreadRunError::TargetRunMismatch { .. } | ThreadRunError::AmbiguousRunTarget => {
            native_json(
                StatusCode::CONFLICT,
                json!({"error":"Run does not uniquely match the target thread"}),
                headers,
            )
        }
        ThreadRunError::RunIdentityExhausted => native_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error":"Abort unavailable"}),
            headers,
        ),
        _ => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Internal server error"}),
            headers,
        ),
    }
}

fn invalid(headers: &HeaderMap, field: &str, message: &str) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":[{"path":[field],"message":message}]}),
        headers,
    )
}

fn body_too_large(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::PAYLOAD_TOO_LARGE,
        json!({"error":"Request body too large"}),
        headers,
    )
}

fn not_found(headers: &HeaderMap) -> Response {
    native_json(StatusCode::NOT_FOUND, json!({"error":"Not found"}), headers)
}
