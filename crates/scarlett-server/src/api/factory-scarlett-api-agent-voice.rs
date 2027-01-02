#![forbid(unsafe_code)]

use axum::Extension;
use axum::body::to_bytes;
use axum::extract::{Path, Request};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use serde_json::{Map, Value, json};

use super::factory_scarlett_api_agents::{
    agent_is_registered, agent_not_found, json_type_name, malformed_json,
    optional_string_schema_issue, root_not_object, route_gate_failure, string_schema_issue,
};
use super::parity::mastra::stored_scope::StoredScope;
use super::{
    ProjectReads, factory_request_gate,
    factory_web_voice::agent::{self, Action},
    native_json,
};

const NO_MODEL_ERROR: &str = "No model available: this run started without a controller session context, so no model selection could be resolved.";
const BODY_LIMIT: usize = 1_048_576;

pub(super) async fn get_speakers(
    Extension(storage): Extension<ProjectReads>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    if let Some(response) = route_gate_failure(&request) {
        return response;
    }
    dispatch(
        &storage,
        StoredScope::of(request.extensions()),
        &agent_id,
        request.headers(),
        Action::Speakers,
    )
    .await
}

pub(super) async fn get_listener(
    Extension(storage): Extension<ProjectReads>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    if let Some(response) = route_gate_failure(&request) {
        return response;
    }
    dispatch(
        &storage,
        StoredScope::of(request.extensions()),
        &agent_id,
        request.headers(),
        Action::Listener,
    )
    .await
}

pub(super) async fn speak(
    Extension(storage): Extension<ProjectReads>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    let headers = request.headers().clone();
    if let Some(response) = post_gate(&request) {
        return response;
    }
    let scope = StoredScope::of(request.extensions()).cloned();
    let body = match read_body(request, &headers, speak_issues).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    dispatch(
        &storage,
        scope.as_ref(),
        &agent_id,
        &headers,
        Action::Speak(body),
    )
    .await
}

pub(super) async fn listen(
    Extension(storage): Extension<ProjectReads>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    let headers = request.headers().clone();
    if let Some(response) = post_gate(&request) {
        return response;
    }
    let scope = StoredScope::of(request.extensions()).cloned();
    let body = match read_body(request, &headers, listen_issues).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    dispatch(
        &storage,
        scope.as_ref(),
        &agent_id,
        &headers,
        Action::Listen(body),
    )
    .await
}

async fn dispatch(
    storage: &ProjectReads,
    scope: Option<&StoredScope>,
    agent_id: &str,
    headers: &HeaderMap,
    action: Action,
) -> Response {
    if !agent_is_registered(agent_id) {
        match published(storage, scope, agent_id).await {
            Ok(Some(_)) => {}
            Ok(None) => return agent_not_found(agent_id, headers),
            Err(_) => {
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Internal Server Error"}),
                    headers,
                );
            }
        }
    }
    match &action {
        Action::Speak(body) if body.get("text").and_then(Value::as_str) == Some("") => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"text is required"}),
                headers,
            );
        }
        Action::Listen(body) if body.get("audio").is_none_or(is_falsy) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Audio data is required"}),
                headers,
            );
        }
        _ => {}
    }
    agent::execute(storage, headers, action)
        .await
        .unwrap_or_else(|| no_model(headers))
}

fn no_model(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": NO_MODEL_ERROR}),
        headers,
    )
}

fn post_gate(request: &Request) -> Option<Response> {
    if !factory_request_gate::local_request(request) {
        return Some(native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        ));
    }
    if *request.method() != Method::POST {
        return Some(factory_request_gate::not_found(request));
    }
    None
}

async fn read_body(
    request: Request,
    headers: &HeaderMap,
    issues: fn(&Map<String, Value>) -> Vec<Value>,
) -> Result<Map<String, Value>, Response> {
    let bytes = match to_bytes(request.into_body(), BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return Err(native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": "Invalid request body", "issues": [{"field": "body", "message": "Invalid request body"}]}),
                headers,
            ));
        }
    };
    if bytes.is_empty() {
        return Err(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid request body", "issues": [{"field": "root", "message": "Invalid input: expected object, received undefined"}]}),
            headers,
        ));
    }
    let payload = serde_json::from_slice::<Value>(&bytes)
        .map_err(|error| malformed_json(&bytes, &error, headers))?;
    let object = match payload {
        Value::Object(object) => object,
        other => return Err(root_not_object(&other, headers)),
    };
    let issues = issues(&object);
    if !issues.is_empty() {
        return Err(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid request body", "issues": issues}),
            headers,
        ));
    }
    Ok(object)
}

fn speak_issues(body: &Map<String, Value>) -> Vec<Value> {
    let mut issues = Vec::new();
    issues.extend(string_schema_issue("text", body.get("text")));
    issues.extend(optional_string_schema_issue(
        "speakerId",
        body.get("speakerId"),
    ));
    match body.get("options") {
        None => {}
        Some(Value::Object(options)) => issues.extend(optional_string_schema_issue(
            "options.speaker",
            options.get("speaker"),
        )),
        Some(other) => issues.push(json!({
            "field": "options",
            "message": format!(
                "Invalid input: expected object, received {}",
                json_type_name(Some(other))
            ),
        })),
    }
    issues
}

fn listen_issues(body: &Map<String, Value>) -> Vec<Value> {
    let mut issues = Vec::new();
    if !body.contains_key("audio") {
        issues.push(json!({
            "field": "audio",
            "message": "Invalid input: expected nonoptional, received undefined",
        }));
    }
    match body.get("options") {
        None | Some(Value::Object(_)) => {}
        Some(other) => issues.push(json!({
            "field": "options",
            "message": format!(
                "Invalid input: expected record, received {}",
                json_type_name(Some(other))
            ),
        })),
    }
    issues
}

fn is_falsy(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Bool(flag) => !flag,
        Value::Number(number) => number.as_f64() == Some(0.0),
        Value::String(text) => text.is_empty(),
        Value::Array(_) | Value::Object(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::super::factory_scarlett_api_agents::registry;

    #[test]
    fn snapshot_has_no_configured_voice_providers() {
        let voices = registry()
            .get("voiceConfigured")
            .and_then(serde_json::Value::as_object)
            .cloned()
            .unwrap_or_default();
        assert!(voices.values().all(|flag| flag.as_bool() == Some(false)));
    }
}

async fn published(
    storage: &ProjectReads,
    scope: Option<&StoredScope>,
    id: &str,
) -> Result<Option<Value>, sqlx::Error> {
    if let Some(agent) = super::factory_scarlett_api_agents::rendered_agent("agents", id) {
        return Ok(Some(agent));
    }
    super::factory_scarlett_api_stored_agents::published_agent_in(&storage.pool, scope, id).await
}
