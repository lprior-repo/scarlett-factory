//! Native `POST /api/agents/:agentId/voice/{speak,listen}` and the deprecated `/speak` and `/listen` aliases.
//!
//! Scarlett registers no voice provider. The body contract, the `text`/`audio` checks, the missing-agent
//! answer and the missing-model answer come from the shipped registry. Agents the registry marks
//! `voiceConfigured` keep the original proxy, matching the GET voice routes.

use axum::body::{Body, to_bytes};
use axum::extract::{Path, Request, State};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use serde_json::{Map, Value, json};

use super::factory_mastra_api_agents::{
    default_voice_model_error, malformed_json, registry, root_not_object,
};
use super::factory_request_gate;
use super::{Original, native_json, original};

const BODY_LIMIT: usize = 1_048_576;
const NO_VOICE_PROVIDER: &str = "No voice provider configured";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Voice {
    Speak,
    Listen,
}

pub(super) async fn speak(
    State(original): State<Original>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    handle(Voice::Speak, original, agent_id, request).await
}

pub(super) async fn listen(
    State(original): State<Original>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    handle(Voice::Listen, original, agent_id, request).await
}

async fn handle(voice: Voice, original: Original, agent_id: String, request: Request) -> Response {
    if !factory_request_gate::local_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        );
    }
    if request.method() != Method::POST {
        return original::proxy(State(original), request).await;
    }
    let (parts, body) = request.into_parts();
    let bytes = match to_bytes(body, BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": "Invalid request body", "issues": [{"field": "body", "message": "Invalid request body"}]}),
                &parts.headers,
            );
        }
    };
    let payload = if bytes.is_empty() {
        None
    } else {
        match serde_json::from_slice::<Value>(&bytes) {
            Ok(payload) => Some(payload),
            Err(error) => return malformed_json(&bytes, &error, &parts.headers),
        }
    };
    let object = match payload.as_ref() {
        // An omitted body fails the object root on both routes.
        None => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": "Invalid request body", "issues": [{"field": "root", "message": "Invalid input: expected object, received undefined"}]}),
                &parts.headers,
            );
        }
        Some(value) => match value.as_object() {
            Some(object) => object,
            None => return root_not_object(value, &parts.headers),
        },
    };
    let issues = field_issues(voice, object);
    if !issues.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid request body", "issues": issues}),
            &parts.headers,
        );
    }
    let field = |key: &str| object.get(key);
    match voice {
        Voice::Speak if field("text").and_then(Value::as_str) == Some("") => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": "text is required"}),
                &parts.headers,
            );
        }
        Voice::Listen if is_falsy(field("audio")) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": "Audio data is required"}),
                &parts.headers,
            );
        }
        _ => {}
    }
    let registry = registry();
    if registry
        .get("agents")
        .and_then(|agents| agents.get(&agent_id))
        .is_none()
    {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error": format!("Agent with id {agent_id} not found")}),
            &parts.headers,
        );
    }
    if registry
        .get("voiceConfigured")
        .and_then(|voices| voices.get(&agent_id))
        .and_then(Value::as_bool)
        == Some(true)
    {
        let request = Request::from_parts(parts, Body::from(bytes));
        return original::proxy(State(original), request).await;
    }
    if let Some(response) = default_voice_model_error(&registry, &agent_id, &parts.headers) {
        return response;
    }
    match voice {
        Voice::Speak => native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": NO_VOICE_PROVIDER}),
            &parts.headers,
        ),
        Voice::Listen => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": NO_VOICE_PROVIDER}),
            &parts.headers,
        ),
    }
}

/// Zod's field verdicts for the route body, in schema key order.
fn field_issues(voice: Voice, object: &Map<String, Value>) -> Vec<Value> {
    let mut issues = Vec::new();
    match voice {
        Voice::Speak => {
            if !object.get("text").is_some_and(Value::is_string) {
                issues.push(issue("text", "string", object.get("text")));
            }
            if let Some(speaker_id) = object.get("speakerId").filter(|value| !value.is_string()) {
                issues.push(issue("speakerId", "string", Some(speaker_id)));
            }
            match object.get("options") {
                None => {}
                Some(Value::Object(options)) => {
                    if let Some(speaker) = options.get("speaker").filter(|value| !value.is_string())
                    {
                        issues.push(issue("options.speaker", "string", Some(speaker)));
                    }
                }
                Some(other) => issues.push(issue("options", "object", Some(other))),
            }
        }
        Voice::Listen => {
            // `audio` is `z.unknown()`: zod rejects an absent key, while an explicit null passes
            // and is caught by the handler's truthiness guard.
            if !object.contains_key("audio") {
                issues.push(json!({
                    "field": "audio",
                    "message": "Invalid input: expected nonoptional, received undefined"
                }));
            }
            if let Some(options) = object.get("options").filter(|value| !value.is_object()) {
                issues.push(issue("options", "record", Some(options)));
            }
        }
    }
    issues
}

fn issue(field: &str, expected: &str, value: Option<&Value>) -> Value {
    let received = match value {
        None => "undefined",
        Some(Value::Null) => "null",
        Some(Value::Bool(_)) => "boolean",
        Some(Value::Number(_)) => "number",
        Some(Value::String(_)) => "string",
        Some(Value::Array(_)) => "array",
        Some(Value::Object(_)) => "object",
    };
    json!({"field": field, "message": format!("Invalid input: expected {expected}, received {received}")})
}

/// JavaScript truthiness for the handler's `!audio` guard.
fn is_falsy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::Bool(flag)) => !flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n == 0.0 || n.is_nan()),
        Some(Value::String(text)) => text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{Voice, field_issues, is_falsy};
    use serde_json::{Map, Value, json};

    fn object(value: &Value) -> &Map<String, Value> {
        value.as_object().unwrap_or_else(|| panic!("test payload must be an object"))
    }

    #[test]
    fn speak_options_must_be_an_object_not_an_array() {
        let payload = json!({"text": "hi", "options": []});
        let issues = field_issues(Voice::Speak, object(&payload));
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0]["field"], "options");
        assert_eq!(issues[0]["message"], "Invalid input: expected object, received array");
    }

    #[test]
    fn speak_missing_text_reports_undefined() {
        let payload = json!({});
        let issues = field_issues(Voice::Speak, object(&payload));
        assert_eq!(issues[0]["field"], "text");
        assert_eq!(issues[0]["message"], "Invalid input: expected string, received undefined");
    }

    #[test]
    fn listen_options_must_be_a_record() {
        let payload = json!({"audio": "AAAA", "options": null});
        let issues = field_issues(Voice::Listen, object(&payload));
        assert_eq!(issues[0]["message"], "Invalid input: expected record, received null");
    }

    #[test]
    fn listen_missing_audio_key_is_nonoptional_not_a_handler_guard() {
        let payload = json!({});
        let issues = field_issues(Voice::Listen, object(&payload));
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0]["field"], "audio");
        assert_eq!(issues[0]["message"], "Invalid input: expected nonoptional, received undefined");
    }

    #[test]
    fn listen_explicit_null_audio_passes_zod_and_hits_truthiness_guard() {
        let payload = json!({"audio": null});
        assert!(field_issues(Voice::Listen, object(&payload)).is_empty());
        assert!(is_falsy(payload.get("audio")));
    }

    #[test]
    fn falsy_audio_matches_javascript_truthiness() {
        assert!(is_falsy(None));
        assert!(is_falsy(Some(&json!(0))));
        assert!(is_falsy(Some(&json!(""))));
        assert!(!is_falsy(Some(&json!([]))));
        assert!(!is_falsy(Some(&json!("AAAA"))));
    }
}
