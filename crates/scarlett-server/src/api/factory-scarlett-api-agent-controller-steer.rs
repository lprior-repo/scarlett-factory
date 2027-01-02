use super::{
    ProjectReads,
    lifecycle::Registry,
    turn::{self, TurnRuntime},
};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Map, Value, json};

use super::approval::{json_body_error, json_body_source, root_issue, type_issue};
use super::controller_not_found;
use crate::units::{
    factory_scarlett_api_agent_subscribe::{self as runs, FollowUp},
    hono_decode_component, native_json,
};

pub const BODY_LIMIT: usize = 4_718_592;

const MAX_FILE_DATA: usize = 14_680_064;
const MAX_FILES: usize = 20;
const MAX_TOTAL_DATA: usize = 29_360_128;
const CONTROLLER_ID: &str = "code";

pub(super) struct SteerRequest<'a> {
    pub(super) controller_id: &'a str,
    pub(super) session_id: &'a str,
    pub(super) follow_up: bool,
    pub(super) raw_body: Option<&'a [u8]>,
    pub(super) headers: &'a HeaderMap,
    pub(super) scope: Option<&'a crate::units::parity::ProjectScope>,
}

pub(super) async fn handle(
    storage: &ProjectReads,
    registry: &Registry,
    runtime: Option<&TurnRuntime>,
    request: SteerRequest<'_>,
) -> Response {
    let SteerRequest {
        controller_id,
        session_id,
        follow_up,
        raw_body,
        headers,
        scope,
    } = request;
    let operation = if follow_up {
        "error queuing controller follow-up"
    } else {
        "error steering controller session"
    };
    let body = match gate_body(raw_body, headers) {
        BodyGate::TooLarge => {
            return native_json(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({"error": "Request body too large"}),
                headers,
            );
        }
        BodyGate::Undefined => Body::Undefined,
        BodyGate::ParseError(message) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": "Invalid request body", "issues": [{"field": "body", "message": message}]}),
                headers,
            );
        }
        BodyGate::Value(value) => Body::Value(value),
    };
    if let Some(issues) = schema_issues(&body) {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid request body", "issues": issues}),
            headers,
        );
    }
    let controller = hono_decode_component(controller_id);
    let session_id = hono_decode_component(session_id);
    if controller != CONTROLLER_ID {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller),
            headers,
        );
    }
    let Body::Value(Value::Object(mut fields)) = body else {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": operation}),
            headers,
        );
    };
    let Some(text) = fields
        .get("message")
        .and_then(Value::as_str)
        .map(str::to_owned)
    else {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": operation}),
            headers,
        );
    };
    let Some(runtime) = runtime else {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": operation}),
            headers,
        );
    };
    if !follow_up
        && let Err(mut response) =
            super::abort::interrupt_current_in(registry, storage, &session_id, Some(runtime), scope)
                .await
    {
        *response.headers_mut() = headers.clone();
        return response;
    }
    fields.retain(|name, _| matches!(name.as_str(), "message" | "requestContext" | "files"));
    let message = FollowUp {
        signal: Value::Object(fields),
        text,
    };
    Box::pin(turn::submit_signal(
        runtime,
        registry,
        storage,
        &session_id,
        message,
        (operation, headers),
        scope,
    ))
    .await
}

enum Body {
    Undefined,
    Value(Value),
}

enum BodyGate {
    TooLarge,
    Undefined,
    ParseError(String),
    Value(Value),
}

fn gate_body(raw: Option<&[u8]>, headers: &HeaderMap) -> BodyGate {
    let Some(raw) = raw else {
        return BodyGate::TooLarge;
    };
    let Some(text) = json_body_source(raw, headers) else {
        return BodyGate::Undefined;
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(value) => BodyGate::Value(value),
        Err(_) => BodyGate::ParseError(v8_json_error(&text)),
    }
}

fn object_fields(body: &Body) -> Option<&Map<String, Value>> {
    match body {
        Body::Undefined => None,
        Body::Value(value) => value.as_object(),
    }
}

fn schema_issues(body: &Body) -> Option<Vec<Value>> {
    let Some(fields) = object_fields(body) else {
        let value = match body {
            Body::Undefined => None,
            Body::Value(value) => Some(value),
        };
        return Some(vec![root_issue(value)]);
    };
    let mut issues: Vec<Value> = Vec::new();
    match fields.get("message") {
        Some(value) if value.is_string() => {}
        value => issues.push(type_issue("message", "string", value)),
    }
    if let Some(value) = fields.get("requestContext")
        && !value.is_object()
    {
        issues.push(type_issue("requestContext", "record", Some(value)));
    }
    if let Some(value) = fields.get("files") {
        issues.extend(files_issues(value));
    }
    (!issues.is_empty()).then_some(issues)
}

fn files_issues(value: &Value) -> Vec<Value> {
    let Some(items) = value.as_array() else {
        return vec![type_issue("files", "array", Some(value))];
    };
    if items.len() > MAX_FILES {
        return vec![json!({
            "field": "files",
            "message": "Too big: expected array to have <=20 items",
        })];
    }
    let mut issues: Vec<Value> = Vec::new();
    let mut total = 0usize;
    for (index, item) in items.iter().enumerate() {
        let Some(item_fields) = item.as_object() else {
            issues.push(type_issue(&format!("files.{index}"), "object", Some(item)));
            continue;
        };
        match item_fields.get("data") {
            None => {
                issues.push(type_issue(&format!("files.{index}.data"), "string", None));
                false
            }
            Some(value) if value.is_string() => {
                let len = value.as_str().map_or(0, str::len);
                if len > MAX_FILE_DATA {
                    issues.push(json!({
                        "field": format!("files.{index}.data"),
                        "message": "Too big: expected string to have <=14680064 characters",
                    }));
                    false
                } else {
                    total += len;
                    true
                }
            }
            Some(value) => {
                issues.push(type_issue(
                    &format!("files.{index}.data"),
                    "string",
                    Some(value),
                ));
                false
            }
        };
        match item_fields.get("mediaType") {
            None => issues.push(type_issue(
                &format!("files.{index}.mediaType"),
                "string",
                None,
            )),
            Some(value) if value.is_string() => {}
            Some(value) => issues.push(type_issue(
                &format!("files.{index}.mediaType"),
                "string",
                Some(value),
            )),
        }
    }
    if issues.is_empty() && total > MAX_TOTAL_DATA {
        issues.push(json!({"field": "files", "message": "Total attachment size exceeds limit"}));
    }
    issues
}

pub(super) fn rejected_steer(error: runs::ThreadRunError, headers: &HeaderMap) -> Response {
    let (status, message) = match error {
        runs::ThreadRunError::QueueFull => (StatusCode::TOO_MANY_REQUESTS, "Agent queue is full"),
        runs::ThreadRunError::NoActiveRun => (StatusCode::NOT_FOUND, "Active run not found"),
        runs::ThreadRunError::AlreadyActive { .. } => {
            (StatusCode::CONFLICT, "Thread already has an active run")
        }
        runs::ThreadRunError::TargetRunMismatch { .. }
        | runs::ThreadRunError::AmbiguousRunTarget => (
            StatusCode::CONFLICT,
            "Run does not uniquely match the target thread",
        ),
        _ => (
            StatusCode::CONFLICT,
            "Controller signal could not be queued",
        ),
    };
    native_json(status, json!({"error":message}), headers)
}

fn v8_json_error(text: &str) -> String {
    json_body_error(text).unwrap_or_default()
}
#[cfg(test)]
#[path = "factory-scarlett-api-agent-controller-steer-tests.rs"]
mod tests;
