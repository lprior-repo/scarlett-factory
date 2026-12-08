//! Native AgentController no-session contract.
//!
//! Scarlett fixes the controller id to `code` (`@mastra/factory/dist/factory.js:164`)
//! and configures `modes: false`; Code SDK turns that into its single Build mode
//! (`@mastra/code-sdk/dist/index.js:943`, `agents/modes/build.js:3-4`).
//! The list handler serializes these configured modes
//! (`agent-controller-iTmSe1qY.js:1290-1316`).
//!
//! Native-only Scarlett has no live Mastra session. This module reproduces
//! controller initialization reads, empty thread listings, request validation,
//! and the original not-started/not-found error branches. Successful operations
//! against an existing live session remain on Mastra: session recovery maps
//! SESSION_NOT_STARTED to 404 in `agent-controller-iTmSe1qY.js:211-233`, with
//! callers at `600-767,916-1206,1394-1614,1698-1978`. The special code transcript
//! endpoint remains the separate native route in `factory-router.rs`.

use axum::{
    body::{Body, to_bytes},
    extract::{Request, State},
    http::{Method, StatusCode},
    response::Response,
};
use serde_json::{Value, json};

use super::{Original, local_mutation_request, native_json, original, plain_loopback_request};

const BODY_LIMIT: usize = 1_048_576;

#[derive(Clone, Copy)]
enum BodyContract {
    SessionCreate,
    Required(&'static [&'static str]),
    Object,
}

fn body_contract(method: &Method, path: &str) -> Option<BodyContract> {
    match (method, path) {
        (&Method::POST, p) if p.ends_with("/sessions") => Some(BodyContract::SessionCreate),
        (&Method::POST, p)
            if p.ends_with("/messages") || p.ends_with("/steer") || p.ends_with("/follow-up") =>
        {
            Some(BodyContract::Required(&["message"]))
        }
        (&Method::POST, p) if p.ends_with("/tool-approval") => {
            Some(BodyContract::Required(&["toolCallId", "approved"]))
        }
        (&Method::POST, p) if p.ends_with("/tool-suspension") => {
            Some(BodyContract::Required(&["toolCallId", "resumeData"]))
        }
        (&Method::POST, p) if p.ends_with("/mode") => Some(BodyContract::Required(&["modeId"])),
        (&Method::POST, p) if p.ends_with("/model") => Some(BodyContract::Required(&["modelId"])),
        (&Method::POST, p) if p.ends_with("/thread") => Some(BodyContract::Required(&["threadId"])),
        (&Method::POST, p) if p.ends_with("/notifications") => {
            Some(BodyContract::Required(&["source", "kind", "summary"]))
        }
        (&Method::POST, p) if p.ends_with("/resource") => {
            Some(BodyContract::Required(&["newResourceId"]))
        }
        (&Method::POST, p) if p.ends_with("/goal") => Some(BodyContract::Required(&["objective"])),
        (&Method::PUT, p) if p.ends_with("/goal") => Some(BodyContract::Object),
        (&Method::PUT, p) if p.ends_with("/permissions/category") => {
            Some(BodyContract::Required(&["category", "policy"]))
        }
        (&Method::PUT, p) if p.ends_with("/permissions/tool") => {
            Some(BodyContract::Required(&["toolName", "policy"]))
        }
        (&Method::PUT, p) if p.ends_with("/state") => Some(BodyContract::Required(&["state"])),
        (&Method::POST, p) if p.ends_with("/threads/clone") => Some(BodyContract::Object),
        (&Method::POST, p) if p.ends_with("/threads") => Some(BodyContract::Object),
        (&Method::PUT, p) if p.contains("/threads/") => Some(BodyContract::Required(&["title"])),
        _ => None,
    }
}

fn validation_failure(contract: BodyContract, body: Option<&Value>) -> Option<Value> {
    let issue = |field: &str, message: String| json!({"error":"Invalid request body","issues":[{"field":field,"message":message}]});
    let Some(Value::Object(object)) = body else {
        return Some(issue(
            "root",
            "Invalid input: expected object, received undefined".to_owned(),
        ));
    };
    match contract {
        BodyContract::SessionCreate
            if !object.contains_key("resourceId") && !object.contains_key("sessionId") =>
        {
            Some(issue(
                "root",
                "resourceId or sessionId is required".to_owned(),
            ))
        }
        BodyContract::Required(fields) => fields.iter().find_map(|field| {
            let valid = object.get(*field).is_some_and(|value| match *field {
                "approved" => value.is_boolean(),
                "resumeData" | "state" => true,
                _ => value.is_string(),
            });
            (!valid).then(|| {
                let received = object
                    .get(*field)
                    .map_or("undefined", |value| json_kind(value));
                issue(
                    field,
                    format!(
                        "Invalid input: expected {}, received {received}",
                        expected_kind(field)
                    ),
                )
            })
        }),
        BodyContract::SessionCreate | BodyContract::Object => None,
    }
}

fn json_kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn expected_kind(field: &str) -> &'static str {
    match field {
        "approved" => "boolean",
        "resumeData" | "state" => "object",
        _ => "string",
    }
}

fn static_body(path: &str, segments: &[&str]) -> Option<Value> {
    match path {
        "/api/agent-controller" => Some(json!({"agentControllers":[{"id":"code"}]})),
        "/api/agent-controller/code/modes" => {
            Some(json!({"modes":[{"id":"build","name":"Build"}]}))
        }
        "/api/agent-controller/code/active-runs" => Some(json!({"runs":[]})),
        "/api/agent-controller/code/models" => Some(json!({"models":[]})),
        "/api/agent-controller/code/workspace" => Some(json!({"hasWorkspace":true,"isReady":true})),
        _ if segments.len() == 7
            && segments[1..5] == ["api", "agent-controller", "code", "sessions"]
            && segments[6] == "threads" =>
        {
            Some(json!({"threads":[]}))
        }
        _ => None,
    }
}

fn controller_not_found(controller_id: &str) -> Value {
    json!({"error":format!("agent controller \"{controller_id}\" not found")})
}

fn session_not_started(session_id: &str) -> Value {
    json!({"error":format!(
        "No session \"{session_id}\" has been started. Create it with POST /agent-controller/:controllerId/sessions first."
    )})
}

fn recognized_session_path(method: &Method, segments: &[&str]) -> bool {
    segments.len() >= 5
        && segments[1..3] == ["api", "agent-controller"]
        && segments[4] == "sessions"
        && match segments.len() {
            5 => *method == Method::POST,
            6 => *method == Method::GET,
            7 => {
                (*method == Method::GET && segments[6] == "threads")
                    || (*method == Method::POST
                        && matches!(
                            segments[6],
                            "threads"
                                | "messages"
                                | "steer"
                                | "follow-up"
                                | "abort"
                                | "tool-approval"
                                | "tool-suspension"
                                | "mode"
                                | "model"
                                | "thread"
                                | "notifications"
                                | "resource"
                                | "goal"
                        ))
                    || (*method == Method::GET
                        && matches!(
                            segments[6],
                            "stream" | "om" | "resources" | "goal" | "permissions"
                        ))
                    || (*method == Method::PUT && matches!(segments[6], "goal" | "state"))
                    || (*method == Method::DELETE && segments[6] == "goal")
            }
            8 => {
                ((*method == Method::DELETE || *method == Method::PUT) && segments[6] == "threads")
                    || (*method == Method::POST && matches!(segments[6], "threads" | "permissions"))
                    || (*method == Method::PUT
                        && segments[6] == "permissions"
                        && matches!(segments[7], "category" | "tool"))
            }
            9 => *method == Method::POST && segments[6] == "threads" && segments[8] == "owner",
            _ => false,
        }
}

/// List controllers. In the disposable lab there is one built-in controller.
pub(super) fn list_controllers() -> (axum::http::StatusCode, Value) {
    (
        axum::http::StatusCode::OK,
        json!([
            {
                "id": "code",
                "name": "Code",
                "type": "code",
                "config": { "modes": false },
                "status": "ready"
            }
        ]),
    )
}

/// Get session state. Returns a minimal state object.
pub(super) async fn get_session_state(
    _pool: &sqlx::PgPool,
    controller_id: &str,
    session_id: &str,
    _thread_id: Option<&str>,
) -> (axum::http::StatusCode, Value) {
    if controller_id != "code" {
        return (
            axum::http::StatusCode::NOT_FOUND,
            controller_not_found(controller_id),
        );
    }
    (
        axum::http::StatusCode::OK,
        json!({
            "sessionId": session_id,
            "state": {},
            "threadId": null,
            "goal": null,
            "lastMessage": null
        }),
    )
}

/// Set session state.
pub(super) async fn set_session_state(
    _pool: &sqlx::PgPool,
    controller_id: &str,
    session_id: &str,
    state: &Value,
) -> (axum::http::StatusCode, Value) {
    if controller_id != "code" {
        return (
            axum::http::StatusCode::NOT_FOUND,
            controller_not_found(controller_id),
        );
    }
    (
        axum::http::StatusCode::OK,
        json!({
            "sessionId": session_id,
            "state": state,
            "threadId": null,
            "goal": null
        }),
    )
}

/// List active runs. In the lab, no runs are active.
pub(super) fn list_active_runs(controller_id: &str) -> (axum::http::StatusCode, Value) {
    if controller_id != "code" {
        return (
            axum::http::StatusCode::NOT_FOUND,
            controller_not_found(controller_id),
        );
    }
    (axum::http::StatusCode::OK, json!({ "activeRuns": [] }))
}

/// List threads for a session. In the lab, return empty.
pub(super) async fn list_threads(
    _pool: &sqlx::PgPool,
    controller_id: &str,
    _session_id: &str,
    _limit: Option<u64>,
    _tags: Option<&str>,
) -> (axum::http::StatusCode, Value) {
    if controller_id != "code" {
        return (
            axum::http::StatusCode::NOT_FOUND,
            controller_not_found(controller_id),
        );
    }
    (axum::http::StatusCode::OK, json!({ "threads": [] }))
}

/// List available models. In the lab, return empty.
pub(super) fn list_models(controller_id: &str) -> (axum::http::StatusCode, Value) {
    if controller_id != "code" {
        return (
            axum::http::StatusCode::NOT_FOUND,
            controller_not_found(controller_id),
        );
    }
    (axum::http::StatusCode::OK, json!({ "models": [] }))
}

/// List available modes. In the lab, return empty.
pub(super) fn list_modes(controller_id: &str) -> (axum::http::StatusCode, Value) {
    if controller_id != "code" {
        return (
            axum::http::StatusCode::NOT_FOUND,
            controller_not_found(controller_id),
        );
    }
    (axum::http::StatusCode::OK, json!({ "modes": [] }))
}

/// Get workspace status. In the lab, return default.
pub(super) fn workspace_status(controller_id: &str) -> (axum::http::StatusCode, Value) {
    if controller_id != "code" {
        return (
            axum::http::StatusCode::NOT_FOUND,
            controller_not_found(controller_id),
        );
    }
    (
        axum::http::StatusCode::OK,
        json!({
            "status": "clean",
            "modifiedFiles": [],
            "stagedFiles": []
        }),
    )
}

pub(super) async fn handle(State(original_state): State<Original>, request: Request) -> Response {
    let path = request.uri().path().to_owned();
    let segments = path.split('/').collect::<Vec<_>>();
    let static_route = request.method() == Method::GET
        && (path == "/api/agent-controller"
            || matches!(
                path.as_str(),
                "/api/agent-controller/code/modes"
                    | "/api/agent-controller/code/active-runs"
                    | "/api/agent-controller/code/models"
                    | "/api/agent-controller/code/workspace"
            )
            || (segments.len() == 7
                && segments[1..5] == ["api", "agent-controller", "code", "sessions"]
                && segments[6] == "threads"));
    let no_session_route = recognized_session_path(request.method(), &segments);
    let controller_read_route = request.method() == Method::GET
        && segments.len() == 5
        && segments[1..3] == ["api", "agent-controller"]
        && matches!(
            segments[4],
            "modes" | "active-runs" | "models" | "workspace"
        );
    let controller_route = path.starts_with("/api/agent-controller/");
    if !static_route && !no_session_route && !controller_route {
        return original::proxy(State(original_state), request).await;
    }
    if !plain_loopback_request(&request) && !local_mutation_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    }
    let removed_session_scope = (no_session_route || (static_route && path.ends_with("/threads")))
        && request.uri().query().is_some_and(|query| {
            query.split('&').any(|parameter| {
                parameter.split_once('=').map_or(parameter, |(key, _)| key) == "sessionScope"
            })
        });
    if removed_session_scope {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({
                "error":"Invalid query parameters",
                "issues":[{
                    "field":"sessionScope",
                    "message":"sessionScope was removed; address the session by sessionId"
                }]
            }),
            request.headers(),
        );
    }
    let invalid_thread_limit = static_route
        && path.ends_with("/threads")
        && request.uri().query().is_some_and(|query| {
            query.split('&').any(|parameter| {
                parameter.split_once('=').is_some_and(|(key, value)| {
                    key == "limit"
                        && !value.is_empty()
                        && value
                            .parse::<f64>()
                            .map_or(true, |number| !number.is_finite())
                })
            })
        });
    if invalid_thread_limit {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({
                "error":"Invalid query parameters",
                "issues":[{
                    "field":"limit",
                    "message":"Invalid input: expected number, received NaN"
                }]
            }),
            request.headers(),
        );
    }
    if static_route {
        return native_json(
            StatusCode::OK,
            match static_body(&path, &segments) {
                Some(body) => body,
                None => json!({}),
            },
            request.headers(),
        );
    }
    if controller_read_route && segments.get(3).is_some_and(|id| *id != "code") {
        let id = segments.get(3).copied().map_or("", |value| value);
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(id),
            request.headers(),
        );
    }
    if !no_session_route {
        return original::proxy(State(original_state), request).await;
    }
    let (parts, body) = request.into_parts();
    let contract = body_contract(&parts.method, &path);
    let raw_body = match contract {
        Some(_) => to_bytes(body, BODY_LIMIT).await.ok(),
        None => None,
    };
    let parsed_body = raw_body
        .as_ref()
        .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok());
    if let Some(contract) = contract
        && let Some(error) = validation_failure(contract, parsed_body.as_ref())
    {
        return native_json(StatusCode::BAD_REQUEST, error, &parts.headers);
    }
    if segments.get(3).is_some_and(|id| *id != "code") {
        let id = segments.get(3).copied().map_or("", |value| value);
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(id),
            &parts.headers,
        );
    }
    if path.ends_with("/sessions") {
        let body = raw_body.map_or_else(Body::empty, Body::from);
        return original::proxy(State(original_state), Request::from_parts(parts, body)).await;
    }
    let session_id = segments.get(5).copied().map_or("", |value| value);
    let (status, error) = if path.ends_with("/owner") {
        (StatusCode::NOT_FOUND, json!({"error":"Thread not found"}))
    } else if path.ends_with("/resource") {
        (StatusCode::NOT_FOUND, json!({"error":"Session not found"}))
    } else {
        (StatusCode::NOT_FOUND, session_not_started(session_id))
    };
    native_json(status, error, &parts.headers)
}
