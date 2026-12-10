//! Native edge of `POST /api/agents/:agentId/threads/subscribe`: the auth gate, body validation,
//! agent lookup, the empty-threadId 400, and the thread-ownership 403.
//!
//! Original: agents-BahA1CGQ.js:2312 (handler), utils-D3t571cY.js:156-208 (effective ids and
//! `validateThreadOwnership`). Ownership runs only when the body sends `resourceId`, and only for
//! agents with memory (registry `memoryResolution` is not `none`).
//!
//! The SSE stream body is NOT ported: it needs the agent run-stream machinery
//! (`agent.subscribeToThread`, run-registry-CCh16a_c.js:111820). Requests that pass every native
//! check are proxied to the original, which streams them.

#![forbid(unsafe_code)]

use axum::body::{Body, HttpBody, to_bytes};
use axum::extract::{Extension, Request, State};
use axum::http::{HeaderMap, Method, StatusCode, request::Parts};
use axum::response::Response;
use serde_json::{Map, Value, json};

use super::{Original, ProjectReads, local_mutation_request, native_json, original};

const BODY_LIMIT: usize = 4 * 1024 * 1024;

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    if request.method() != Method::POST {
        return original::proxy(State(original), request).await;
    }
    let path = request.uri().path().to_owned();
    let headers = request.headers().clone();
    if !local_mutation_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            &headers,
        );
    }
    let Some(agent_id) = parse_path(&path) else {
        return original::proxy(State(original), request).await;
    };
    if request
        .body()
        .size_hint()
        .upper()
        .is_some_and(|size| size > BODY_LIMIT as u64)
    {
        return original::proxy(State(original), request).await;
    }
    let (parts, body) = request.into_parts();
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        // The body is consumed here, so the original cannot be replayed; this mirrors the
        // generate edge's recorded oversize response.
        return native_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error":"Request body too large"}),
            &headers,
        );
    };
    let input = match serde_json::from_slice::<Value>(&bytes) {
        Ok(input) => input,
        // Only the end-of-input message matches the original's JSON parser output byte-for-byte.
        Err(error) if error.is_eof() && !bytes.is_empty() => {
            return invalid_request(&headers, "body", "Unexpected end of JSON input");
        }
        Err(_) => return proxy_with_body(original, parts, bytes).await,
    };
    let Some(object) = input.as_object() else {
        return proxy_with_body(original, parts, bytes).await;
    };
    if !optional_fields_well_typed(object) {
        return proxy_with_body(original, parts, bytes).await;
    }
    let thread_id = match object.get("threadId") {
        None => {
            return invalid_request(
                &headers,
                "threadId",
                "Invalid input: expected string, received undefined",
            );
        }
        Some(Value::String(thread_id)) => thread_id.as_str(),
        Some(_) => return proxy_with_body(original, parts, bytes).await,
    };
    let known_agent = super::factory_mastra_api_agents::registry()
        .get("agents")
        .and_then(|agents| agents.get(agent_id))
        .is_some();
    if !known_agent {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":format!("Agent with id {agent_id} not found")}),
            &headers,
        );
    }
    if thread_id.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"threadId is required"}),
            &headers,
        );
    }
    // Original `getEffectiveResourceId` uses JS `||`, and the ownership check runs only for a
    // truthy id (utils-D3t571cY.js:156-157, 207-209): an empty string is the same as no resourceId.
    if let Some(resource_id) = object
        .get("resourceId")
        .and_then(Value::as_str)
        .filter(|resource_id| !resource_id.is_empty())
        && has_memory(agent_id)
    {
        let Ok(owner) = sqlx::query_scalar::<_, Option<String>>(
            r#"SELECT "resourceId" FROM mastra_threads WHERE id=$1"#,
        )
        .bind(thread_id)
        .fetch_optional(&storage.pool)
        .await
        .map(|row| row.flatten()) else {
            return proxy_with_body(original, parts, bytes).await;
        };
        if owner.is_some_and(|owner| !owner.is_empty() && owner != resource_id) {
            return native_json(
                StatusCode::FORBIDDEN,
                json!({"error":"Access denied: thread belongs to a different resource"}),
                &headers,
            );
        }
    }
    // SSE stream body: not ported (see module docs). The original streams the run subscription.
    proxy_with_body(original, parts, bytes).await
}

/// Mirrors zod's optional fields: a present field of the wrong type is a validation error the
/// native edge does not reproduce, so the request goes to the original instead.
fn optional_fields_well_typed(object: &Map<String, Value>) -> bool {
    object.get("resourceId").is_none_or(Value::is_string)
        && object.get("withRunStatus").is_none_or(Value::is_boolean)
        && object
            .get("withInitialHistory")
            .is_none_or(Value::is_boolean)
}

/// Registry `memoryResolution` is `none` for agents without memory (workflow-builder); other
/// agents (code-agent) have a memory store, so the ownership check applies to them.
fn has_memory(agent_id: &str) -> bool {
    super::factory_mastra_api_agents::registry()
        .get("memoryResolution")
        .and_then(|map| map.get(agent_id))
        .and_then(Value::as_str)
        .is_some_and(|resolution| resolution != "none")
}

fn parse_path(path: &str) -> Option<&str> {
    let rest = path.strip_prefix("/api/agents/")?;
    let (agent_id, action) = rest.split_once('/')?;
    (agent_id.find('/').is_none() && action == "threads/subscribe").then_some(agent_id)
}

async fn proxy_with_body(original: Original, parts: Parts, bytes: impl Into<Body>) -> Response {
    original::proxy(State(original), Request::from_parts(parts, bytes.into())).await
}

fn invalid_request(headers: &HeaderMap, field: &str, message: &str) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":[{"field":field,"message":message}]}),
        headers,
    )
}
