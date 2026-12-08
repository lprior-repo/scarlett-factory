//! Native tool-approval routes for the Workflow Builder and Code Agent.
//!
//! Code Agent runs can suspend without any `requireApproval` tool: the built-in `ask_user` and
//! `submit_plan` tools call `suspend()` and are registered for `code-agent` (Scarlett never sets
//! `disableBuiltinTools`). The original's approve, decline and send paths resume such a run by
//! `runId`. A resume checks the stored suspended runs: an unknown run gets the not-found response,
//! and a run that does not suspend the named tool call gets `tool_call_not_suspended`. A suspended
//! `request_access` call is checked against its resume schema. Other suspended tools' resumes are
//! not ported yet and keep the not-found response.

use axum::Extension;
use axum::body::to_bytes;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use mastra_harness::resume::{
    NO_MODEL_ERROR, REQUEST_ACCESS, StoredRun, invalid_resume_data, request_access_resume_error,
    resume_data, stored_run, suspended_tool_name, target_is_suspended, tool_call_not_suspended,
};
use mastra_pg::workflow_legacy_snapshot::load_suspended_snapshots_by_run_id;
use serde_json::{Map, Value, json};

use super::factory_mastra_api_agents::{malformed_json, root_not_object};
use super::{Original, ProjectReads, local_mutation_request, native_json, original};

const BODY_LIMIT: usize = 4 * 1024 * 1024;

/// Code Agent resolves model credentials per authenticated user before its network check.
const CODE_AGENT: &str = "code-agent";
/// Scarlett's workflow snapshots live in the `public` schema (`factory_board_workflow`).
const WORKFLOW_SCHEMA: &str = "public";

#[derive(Clone, Copy)]
enum Action {
    /// `approve-tool-call` / `decline-tool-call` (stream) and their `-generate` twins.
    Resume(&'static str, bool),
    /// `approve-network-tool-call` / `decline-network-tool-call`.
    Network,
    /// `send-tool-approval`.
    Send,
}

#[derive(Clone, Copy)]
enum Kind {
    Str,
    Bool,
}

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let path = request.uri().path().to_owned();
    let headers = request.headers().clone();
    if !local_mutation_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            &headers,
        );
    }
    let Some((agent_id, action)) = parse_route(&path) else {
        return original::proxy(State(original), request).await;
    };
    let registry = super::factory_mastra_api_agents::registry();
    let Some(agent) = registry
        .get("agents")
        .and_then(|agents| agents.get(agent_id))
    else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":format!("Agent with id {agent_id} not found")}),
            &headers,
        );
    };
    if request.method() != Method::POST {
        return original::proxy(State(original), request).await;
    }
    let name = agent
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let Ok(bytes) = to_bytes(request.into_body(), BODY_LIMIT).await else {
        return native_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error":"Request body too large"}),
            &headers,
        );
    };
    let body = match serde_json::from_slice::<Value>(&bytes) {
        Ok(Value::Object(body)) => body,
        Ok(payload) => return root_not_object(&payload, &headers),
        Err(error) => return malformed_json(&bytes, &error, &headers),
    };
    let fields: &[(&str, Kind)] = match action {
        Action::Resume(..) => &[("runId", Kind::Str), ("toolCallId", Kind::Str)],
        Action::Network => &[("runId", Kind::Str)],
        Action::Send => &[
            ("resourceId", Kind::Str),
            ("threadId", Kind::Str),
            ("toolCallId", Kind::Str),
            ("approved", Kind::Bool),
        ],
    };
    let issues = field_issues(&body, fields);
    if !issues.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":issues}),
            &headers,
        );
    }
    let field = |key: &str| body.get(key).and_then(Value::as_str).unwrap_or_default();
    match action {
        Action::Resume(..) | Action::Network if field("runId").is_empty() => native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Run id is required"}),
            &headers,
        ),
        Action::Resume(method, approved) => {
            let run_id = field("runId");
            let tool_call_id = field("toolCallId");
            let snapshots =
                match load_suspended_snapshots_by_run_id(&storage.pool, WORKFLOW_SCHEMA, run_id)
                    .await
                {
                    Ok(rows) => rows
                        .into_iter()
                        .map(|(_, snapshot)| snapshot)
                        .collect::<Vec<_>>(),
                    Err(error) => {
                        eprintln!("Tool approval suspended-run lookup failed: {error}");
                        return native_json(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            json!({"error":"Internal server error."}),
                            &headers,
                        );
                    }
                };
            match stored_run(&snapshots) {
                StoredRun::NotSuspended => no_suspended_run(name, method, run_id, &headers),
                StoredRun::Suspended {
                    suspended_tool_call_ids,
                } => {
                    let ids: Vec<&str> =
                        suspended_tool_call_ids.iter().map(String::as_str).collect();
                    if !target_is_suspended(&ids, Some(tool_call_id)) {
                        native_json(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            json!({"error": tool_call_not_suspended(name, method, tool_call_id).message}),
                            &headers,
                        )
                    } else {
                        let reason = body.get("reason").and_then(Value::as_str);
                        let data = resume_data(method, approved, reason);
                        match suspended_tool_name(&snapshots, tool_call_id).as_deref() {
                            Some(REQUEST_ACCESS) => {
                                request_access_resume(name, method, &data, &headers)
                            }
                            // Other suspended tools' resume paths are not ported yet.
                            _ => no_suspended_run(name, method, run_id, &headers),
                        }
                    }
                }
            }
        }
        Action::Network if agent_id == CODE_AGENT => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Tenant model credential policy could not be resolved: the request has no authenticated user."}),
            &headers,
        ),
        // Scarlett's native agents configure no memory store, so the network check always fails.
        Action::Network => native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Memory is required for the agent network to function properly. Please configure memory for the agent."}),
            &headers,
        ),
        Action::Send => {
            let thread_id = field("threadId");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": format!(
                    "Agent \"{name}\" sendToolApproval() could not find an active or suspended run for thread \"{thread_id}\". The run may have already completed or been resumed."
                )}),
                &headers,
            )
        }
    }
}

/// The not-found response for a resume whose `runId` names no run it can act on.
fn no_suspended_run(name: &str, method: &str, run_id: &str, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": format!(
            "Agent \"{name}\" {method}() could not find a suspended run for runId \"{run_id}\". The run has already finished (for example, an earlier approval or resume already handled it), never suspended, or the runId is invalid. Ensure you are calling {method}() only with a runId from a currently-suspended run."
        )}),
        headers,
    )
}

/// A resume of a suspended `request_access` call. The stream route sends `"yes"` or `"n"`, which
/// passes its schema; the run then needs a controller session this port does not have. The
/// generate route sends `{approved}`, which fails the `string | string[]` schema.
fn request_access_resume(name: &str, method: &str, data: &Value, headers: &HeaderMap) -> Response {
    if let Some(validation) = request_access_resume_error(data) {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": invalid_resume_data(name, method, REQUEST_ACCESS, &validation).message}),
            headers,
        );
    }
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": NO_MODEL_ERROR}),
        headers,
    )
}

fn parse_route(path: &str) -> Option<(&str, Action)> {
    let (agent_id, action) = path.strip_prefix("/api/agents/")?.split_once('/')?;
    let action = match action {
        "approve-tool-call" => Action::Resume("resumeStream", true),
        "decline-tool-call" => Action::Resume("resumeStream", false),
        "approve-tool-call-generate" => Action::Resume("resumeGenerate", true),
        "decline-tool-call-generate" => Action::Resume("resumeGenerate", false),
        "approve-network-tool-call" | "decline-network-tool-call" => Action::Network,
        "send-tool-approval" => Action::Send,
        _ => return None,
    };
    Some((agent_id, action))
}

/// Zod-style issues for each required field that is absent or of the wrong JSON type.
fn field_issues(body: &Map<String, Value>, fields: &[(&str, Kind)]) -> Vec<Value> {
    fields
        .iter()
        .filter_map(|(field, kind)| {
            let value = body.get(*field);
            if matches!(
                (*kind, value),
                (Kind::Str, Some(Value::String(_))) | (Kind::Bool, Some(Value::Bool(_)))
            ) {
                return None;
            }
            let expected = match kind {
                Kind::Str => "string",
                Kind::Bool => "boolean",
            };
            let received = match value {
                None => "undefined",
                Some(Value::Null) => "null",
                Some(Value::Bool(_)) => "boolean",
                Some(Value::Number(_)) => "number",
                Some(Value::String(_)) => "string",
                Some(Value::Array(_)) => "array",
                Some(Value::Object(_)) => "object",
            };
            Some(json!({
                "field": field,
                "message": format!("Invalid input: expected {expected}, received {received}"),
            }))
        })
        .collect()
}
