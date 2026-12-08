//! Thread objective routes: `GET|PUT|PATCH|DELETE /api/agents/{agent_id}/threads/{thread_id}/objective`.
//! Contract sources: `state-processor-B9kxpM53.js:7-108` (goal set, update, get, clear) and
//! `run-registry-CCh16a_c.js:88477`. Body parsing (JSON only, by Content-Type), issue shapes, and
//! the check order were measured against the original server by
//! `rust/parity/run-factory-mastra-api-agent-objective-http-oracle.sh`.

use axum::Extension;
use axum::body::to_bytes;
use axum::extract::{Path, Request};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::factory_mastra_api_agent_objective_access::{
    AccessError, agent_has_memory, enforce_thread_access,
};
use super::factory_mastra_api_agent_objective_goal::{
    delete_goal, get_goal, goal_response, patch_goal, put_goal,
};
use super::factory_mastra_api_agents::{
    agent_is_registered, json_type_name, optional_execution_enum_issue, string_schema_issue,
};
use super::factory_request_gate;
use super::{ProjectReads, native_json};
use mastra_pg::thread_state::ThreadStateError;

const BODY_LIMIT: usize = 1_048_576;
const STATUSES: &[&str] = &["active", "paused", "done"];

pub(super) async fn objective(
    Extension(storage): Extension<ProjectReads>,
    Path((agent_id, thread_id)): Path<(String, String)>,
    request: Request,
) -> Response {
    if !factory_request_gate::local_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        );
    }
    if !matches!(
        *request.method(),
        Method::GET | Method::PUT | Method::PATCH | Method::DELETE
    ) {
        return factory_request_gate::not_found(&request);
    }
    let resource_id = query_resource_id(&request);
    let method = request.method().clone();
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let parsed = match method {
        Method::PUT | Method::PATCH => json_body(headers, body).await,
        _ => None,
    };
    let body = match validated_body(&method, parsed) {
        Ok(body) => body,
        Err(issues) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": "Invalid request body", "issues": issues}),
                headers,
            );
        }
    };
    if !agent_is_registered(&agent_id) {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error": format!("Agent with id {agent_id} not found")}),
            headers,
        );
    }
    if !agent_has_memory(&agent_id) {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Memory is not initialized"}),
            headers,
        );
    }
    match enforce_thread_access(&storage.pool, &thread_id, resource_id.as_deref()).await {
        Ok(()) => {}
        Err(AccessError::ThreadNotFound) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error": "Thread not found"}),
                headers,
            );
        }
        Err(AccessError::OtherResource) => {
            return native_json(
                StatusCode::FORBIDDEN,
                json!({"error": "Access denied: thread belongs to a different resource"}),
                headers,
            );
        }
        Err(AccessError::Storage) => return storage_failure(headers),
    }
    match apply(&method, &storage.pool, &thread_id, &body).await {
        Ok(response) => native_json(StatusCode::OK, response, headers),
        Err(_) => storage_failure(headers),
    }
}

async fn apply(
    method: &Method,
    pool: &PgPool,
    thread_id: &str,
    body: &Value,
) -> Result<Value, ThreadStateError> {
    Ok(match *method {
        Method::GET => goal_response(get_goal(pool, thread_id).await?),
        Method::PUT => goal_response(Some(put_goal(pool, thread_id, body).await?)),
        Method::PATCH => goal_response(patch_goal(pool, thread_id, body).await?),
        _ => {
            delete_goal(pool, thread_id).await?;
            json!({})
        }
    })
}

/// PUT requires an object with a string objective; PATCH accepts no body and an optional status.
/// Other methods never read the body.
fn validated_body(method: &Method, parsed: Option<Value>) -> Result<Value, Vec<Value>> {
    let body = match (method, parsed) {
        (&Method::PUT, None) => return Err(vec![root_issue(json_type_name(None))]),
        (_, None) => return Ok(json!({})),
        (_, Some(body)) => body,
    };
    let Some(object) = body.as_object() else {
        return Err(vec![root_issue(json_type_name(Some(&body)))]);
    };
    let issues: Vec<Value> = if *method == Method::PUT {
        string_schema_issue("objective", object.get("objective"))
            .into_iter()
            .collect()
    } else {
        optional_execution_enum_issue("status", object.get("status"), STATUSES)
            .into_iter()
            .collect()
    };
    if issues.is_empty() {
        Ok(body)
    } else {
        Err(issues)
    }
}

fn root_issue(received: &str) -> Value {
    json!({
        "field": "root",
        "message": format!("Invalid input: expected object, received {received}")
    })
}

/// The body is read only for a JSON Content-Type; anything else, or a body that fails to parse,
/// reads as absent.
async fn json_body(headers: &HeaderMap, body: axum::body::Body) -> Option<Value> {
    let is_json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"));
    if !is_json {
        return None;
    }
    let bytes = to_bytes(body, BODY_LIMIT).await.ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn query_resource_id(request: &Request) -> Option<String> {
    let query = request.uri().query()?;
    form_urlencoded::parse(query.as_bytes())
        .find(|(key, _)| key == "resourceId")
        .map(|(_, value)| value.into_owned())
        .filter(|value| !value.is_empty())
}

fn storage_failure(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": "Internal Server Error"}),
        headers,
    )
}
