//! Native agent voice routes: speakers, listener, speak and listen, plus their deprecated aliases.
//!
//! Dist: `@mastra/server` `dist/agents-F3VR5Dkn.js` (under `@mastra/deployer/node_modules`): schemas
//! `:213-221`, `validateBody` `:245-247`, agent 404 `:284`, `GET_SPEAKERS_ROUTE` `:287`,
//! `GENERATE_SPEECH_ROUTE` `:327`, `TRANSCRIBE_SPEECH_ROUTE` `:377` (audio check `:391`), `GET_LISTENER_ROUTE` `:421`.
//! The recorded original is the oracle where it differs from dist: an unknown agent is a 404 before the
//! `text`/`audio` checks (dist checks those first), and the listener 404 reads `Agent with id X not found`.
//! Scarlett registers no voice provider for any agent (`factory-mastra-registry.json` `voiceConfigured` is
//! `false` everywhere; the test below pins that), so every registered agent reaches the no-model 500.

#![forbid(unsafe_code)]

use axum::body::to_bytes;
use axum::extract::{Path, Request};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use serde_json::{Map, Value, json};

use super::factory_mastra_api_agents::{
    agent_is_registered, json_type_name, malformed_json, optional_string_schema_issue,
    root_not_object, route_gate_failure, string_schema_issue,
};
use super::{factory_request_gate, native_json};

const NO_MODEL_ERROR: &str = "No model available: this run started without a controller session context, so no model selection could be resolved.";
const BODY_LIMIT: usize = 1_048_576;

/// `GET /api/agents/:agentId/voice/speakers` and the deprecated `/speakers` alias.
pub(super) async fn get_speakers(Path(agent_id): Path<String>, request: Request) -> Response {
    if let Some(response) = route_gate_failure(&request) {
        return response;
    }
    voice_unavailable(&agent_id, request.headers())
}

/// `GET /api/agents/:agentId/voice/listener`.
pub(super) async fn get_listener(Path(agent_id): Path<String>, request: Request) -> Response {
    if let Some(response) = route_gate_failure(&request) {
        return response;
    }
    voice_unavailable(&agent_id, request.headers())
}

/// `POST /api/agents/:agentId/voice/speak` and the deprecated `/speak` alias.
pub(super) async fn speak(Path(agent_id): Path<String>, request: Request) -> Response {
    let headers = request.headers().clone();
    if let Some(response) = post_gate(&request) {
        return response;
    }
    let body = match read_body(request, &headers, speak_issues).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    if !agent_is_registered(&agent_id) {
        return agent_not_found(&agent_id, &headers);
    }
    if body.get("text").and_then(Value::as_str) == Some("") {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "text is required"}),
            &headers,
        );
    }
    no_model(&headers)
}

/// `POST /api/agents/:agentId/voice/listen` and the deprecated `/listen` alias.
pub(super) async fn listen(Path(agent_id): Path<String>, request: Request) -> Response {
    let headers = request.headers().clone();
    if let Some(response) = post_gate(&request) {
        return response;
    }
    let body = match read_body(request, &headers, listen_issues).await {
        Ok(body) => body,
        Err(response) => return response,
    };
    if !agent_is_registered(&agent_id) {
        return agent_not_found(&agent_id, &headers);
    }
    if body.get("audio").is_none_or(is_falsy) {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Audio data is required"}),
            &headers,
        );
    }
    no_model(&headers)
}

fn voice_unavailable(agent_id: &str, headers: &HeaderMap) -> Response {
    if !agent_is_registered(agent_id) {
        return agent_not_found(agent_id, headers);
    }
    no_model(headers)
}

fn agent_not_found(agent_id: &str, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error": format!("Agent with id {agent_id} not found")}),
        headers,
    )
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

/// Reads the JSON root and returns it once zod's body schema passes. Parse failures and zod
/// issues are reported before the agent lookup, as the route adapter validates bodies first.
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
        // An absent body is `undefined` to the schema, which reports only the root issue.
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

/// `generateSpeechBodySchema` (`agents-F3VR5Dkn.js:213-217`).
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

/// `transcribeSpeechBodySchema` (`agents-F3VR5Dkn.js:218-221`): `audio` is a required key of any
/// type; `options` is an optional record.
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

/// JavaScript truthiness for the `!audio` check: `null`, `false`, `0` and `""` are rejected.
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
    use super::super::factory_mastra_api_agents::registry;

    #[test]
    fn snapshot_has_no_configured_voice_providers() {
        // The native voice branch only models the no-provider `getVoice` failure; a configured
        // provider would need its own native implementation before this snapshot changes.
        let voices = registry()
            .get("voiceConfigured")
            .and_then(serde_json::Value::as_object)
            .cloned()
            .unwrap_or_default();
        assert!(voices.values().all(|flag| flag.as_bool() == Some(false)));
    }
}
