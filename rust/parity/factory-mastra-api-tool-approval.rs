use axum::body::{Body, to_bytes};
use axum::extract::{Extension, Request};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use serde_json::{Map, Value, json};

use super::factory_mastra_api_agent_generate::{self as generate, approval};
use super::factory_mastra_api_agents::{malformed_json, root_not_object};
use super::factory_request_auth::resolve_request_auth;
use super::{ProjectReads, factory_request_gate, local_mutation_request, native_json};

const BODY_LIMIT: usize = 4 * 1024 * 1024;

const CODE_AGENT: &str = "code-agent";

#[derive(Clone, Copy)]
enum Action {
    Resume(&'static str),
    Network,
    Send,
}

#[derive(Clone, Copy)]
enum Kind {
    Str,
    Bool,
}

pub(super) async fn handle(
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
        return factory_request_gate::not_found(&request);
    };
    let Ok(auth) = resolve_request_auth(&request) else {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            &headers,
        );
    };
    let decoded = super::factory_mastra_api_workflows::run_detail::decode_segment(agent_id);
    let agent_id = decoded.as_ref();
    let registry = super::factory_mastra_api_agents::registry();
    let agent = &registry["agents"][agent_id];
    if request.method() != Method::POST {
        return factory_request_gate::not_found(&request);
    }
    let name = agent
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let (parts, request_body) = request.into_parts();
    let Ok(bytes) = to_bytes(request_body, BODY_LIMIT).await else {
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
        Action::Resume(_) if path.contains("/resume-stream") => &[("runId", Kind::Str)],
        Action::Resume(_) => &[("runId", Kind::Str), ("toolCallId", Kind::Str)],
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
    let body = Value::Object(body);
    let field = |key: &str| body.get(key).and_then(Value::as_str).unwrap_or_default();
    if matches!(action, Action::Send) {
        for (key, message) in [
            ("toolCallId", "Tool call id is required"),
            ("threadId", "threadId is required"),
            ("resourceId", "resourceId is required"),
        ] {
            if field(key).is_empty() {
                return native_json(StatusCode::BAD_REQUEST, json!({"error": message}), &headers);
            }
        }
        if body.get("resumeData").is_some_and(|data| !data.is_object()) {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Approval resumeData must be a non-null object"}),
                &headers,
            );
        }
    }
    if !matches!(action, Action::Send) && field("runId").is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Run id is required"}),
            &headers,
        );
    }
    {
        let approved = if path.contains("/resume-stream") {
            body["resumeData"].as_bool().or_else(|| {
                body.pointer("/resumeData/approved")
                    .and_then(Value::as_bool)
            })
        } else if matches!(action, Action::Send) {
            body["approved"].as_bool()
        } else {
            Some(
                path.ends_with("/approve-tool-call")
                    || path.ends_with("/approve-tool-call-generate")
                    || path.ends_with("/approve-network-tool-call"),
            )
        };
        let Some(approved) = approved else {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"An approval decision is required"}),
                &headers,
            );
        };
        if ["toolCallId", "model", "reason"]
            .iter()
            .any(|key| body.get(*key).is_some_and(|v| !v.is_string()))
            || body.get("requestContext").is_some_and(|v| !v.is_object())
        {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body"}),
                &headers,
            );
        }
        let target = match action {
            Action::Send => approval::Target::Thread,
            Action::Network => approval::Target::Network,
            Action::Resume(_) if path.ends_with("-generate") => approval::Target::Generate,
            Action::Resume(_) => approval::Target::Stream,
        };
        match approval::claim(
            &storage.pool,
            &auth.user_id,
            agent_id,
            &body,
            approved,
            target,
        )
        .await
        {
            Ok(mut state) => {
                let run_id = state.run_id.clone();
                let response = if let Some(token) = state.claim.clone() {
                    if path.ends_with("-until-idle")
                        && let Some(limit) = body.get("maxIdleMs")
                    {
                        state.input["maxIdleMs"] = limit.clone();
                    }
                    let response = if state.network.is_some() {
                        generate::network::resume(storage.clone(), auth, parts, state).await
                    } else {
                        let judge = parts.extensions.get().cloned().map(Extension);
                        #[cfg(test)]
                        let endpoint = parts.extensions.get().cloned().map(Extension);
                        generate::dispatch(
                            storage.clone(),
                            judge,
                            #[cfg(test)]
                            endpoint,
                            Request::from_parts(parts, Body::empty()),
                            Some(state),
                        )
                        .await
                    };
                    if let Err(error) = approval::release(&storage.pool, &run_id, &token).await {
                        return approval::storage_error(error, &headers);
                    }
                    response
                } else if state.stream {
                    let mut reply = super::native_raw_json(
                        StatusCode::OK,
                        Body::from(state.stream_output()),
                        &headers,
                    );
                    reply.headers_mut().insert(
                        axum::http::header::CONTENT_TYPE,
                        axum::http::HeaderValue::from_static("text/event-stream"),
                    );
                    reply
                } else {
                    native_json(StatusCode::OK, state.output(), &headers)
                };
                if matches!(action, Action::Send) && response.status().is_success() {
                    return native_json(
                        StatusCode::OK,
                        json!({"accepted":true,"runId":run_id,"toolCallId":field("toolCallId")}),
                        &headers,
                    );
                }
                return response;
            }
            Err(approval::ClaimError::Missing) => {}
            Err(approval::ClaimError::ForeignThread) => {
                return native_json(
                    StatusCode::FORBIDDEN,
                    json!({"error":"Access denied: thread belongs to a different resource"}),
                    &headers,
                );
            }
            Err(approval::ClaimError::Database(error)) => {
                return approval::storage_error(error, &headers);
            }
            Err(approval::ClaimError::Conflict) => {
                return native_json(
                    StatusCode::CONFLICT,
                    json!({"error":"Tool call is not pending approval"}),
                    &headers,
                );
            }
        }
    }
    if agent.is_null() {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":format!("Agent with id {agent_id} not found")}),
            &headers,
        );
    }
    match action {
        Action::Resume(method) => {
            let run_id = field("runId");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": format!(
                    "Agent \"{name}\" {method}() could not find a suspended run for runId \"{run_id}\". The run has already finished (for example, an earlier approval or resume already handled it), never suspended, or the runId is invalid. Ensure you are calling {method}() only with a runId from a currently-suspended run."
                )}),
                &headers,
            )
        }
        Action::Network if agent_id == CODE_AGENT => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Tenant model credential policy could not be resolved: the request has no authenticated user."}),
            &headers,
        ),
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

fn parse_route(path: &str) -> Option<(&str, Action)> {
    let (agent_id, action) = path.strip_prefix("/api/agents/")?.split_once('/')?;
    let action = match action {
        "approve-tool-call"
        | "decline-tool-call"
        | "resume-stream"
        | "resume-stream-until-idle" => Action::Resume("resumeStream"),
        "approve-tool-call-generate" | "decline-tool-call-generate" => {
            Action::Resume("resumeGenerate")
        }
        "approve-network-tool-call" | "decline-network-tool-call" => Action::Network,
        "send-tool-approval" => Action::Send,
        _ => return None,
    };
    Some((agent_id, action))
}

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
