use axum::{
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use serde_json::{Value, json};

use super::{
    ProjectReads, Registry, controller_not_found, json_kind, lifecycle::CreateError, native_json,
    session_not_started,
};
use crate::units::hono_decode_component;
use scarlett_core::contracts::v8_json_diagnostic::json_parse_error;
use scarlett_runtime::pg::{
    thread_session_store::suspended_workflow_names,
    workflow_step_reads::{
        SuspendedResource, SuspendedWorkflowFilter, SuspendedWorkflowRow,
        load_suspended_workflow_metadata,
    },
};
use scarlett_runtime::turn::approval_park::{ApprovalHub, Response as ApprovalResponse};
use std::{borrow::Cow, sync::Arc};

#[derive(Clone)]
struct Parsed {
    tool_call_id: String,
    approved: bool,
    always_allow: bool,
    run_id: Option<String>,
    resume_data: Value,
}

pub(super) fn root_issue(body: Option<&Value>) -> Value {
    let received = body.map_or("undefined", json_kind);
    json!({"field":"root","message":format!("Invalid input: expected object, received {received}")})
}

pub(in crate::units) fn type_issue(field: &str, expected: &str, value: Option<&Value>) -> Value {
    let received = value.map_or("undefined", json_kind);
    json!({"field":field,"message":format!("Invalid input: expected {expected}, received {received}")})
}

pub(super) fn json_body_source<'a>(raw: &'a [u8], headers: &HeaderMap) -> Option<Cow<'a, str>> {
    let is_json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("application/json"));
    if !is_json {
        return None;
    }
    let source = String::from_utf8_lossy(raw);
    (!source.trim().is_empty()).then_some(source)
}

pub(super) fn json_body_error(source: &str) -> Option<String> {
    json_parse_error(source)
}

enum BodyGate {
    TooLarge,
    ParseError(String),
    Parsed(Option<Value>),
}

fn gate_body(raw_body: Option<&[u8]>, headers: &HeaderMap) -> BodyGate {
    let Some(raw_body) = raw_body else {
        return BodyGate::TooLarge;
    };
    let Some(source) = json_body_source(raw_body, headers) else {
        return BodyGate::Parsed(None);
    };
    match serde_json::from_slice::<Value>(raw_body) {
        Ok(value) => BodyGate::Parsed(Some(value)),
        Err(_) => BodyGate::ParseError(
            json_body_error(&source).unwrap_or_else(|| String::from("Unexpected token")),
        ),
    }
}

fn parse_approval(body: Option<&Value>) -> Result<Parsed, Vec<Value>> {
    let Some(Value::Object(body)) = body else {
        return Err(vec![root_issue(body)]);
    };
    let mut issues = Vec::new();
    let tool_call_id = body.get("toolCallId");
    if !tool_call_id.is_some_and(Value::is_string) {
        issues.push(type_issue("toolCallId", "string", tool_call_id));
    }
    let approved = body.get("approved");
    if !approved.is_some_and(Value::is_boolean) {
        issues.push(type_issue("approved", "boolean", approved));
    }
    let always_allow = body.get("alwaysAllowCategory");
    if always_allow.is_some_and(|value| !value.is_boolean()) {
        issues.push(type_issue("alwaysAllowCategory", "boolean", always_allow));
    }
    let request_context = body.get("requestContext");
    if request_context.is_some_and(|value| !value.is_object()) {
        issues.push(type_issue("requestContext", "record", request_context));
    }
    if issues.is_empty()
        && always_allow.and_then(Value::as_bool) == Some(true)
        && approved.and_then(Value::as_bool) == Some(false)
    {
        issues.push(json!({"field":"alwaysAllowCategory","message":"alwaysAllowCategory requires approved: true"}));
    }
    if !issues.is_empty() {
        return Err(issues);
    }
    Ok(Parsed {
        tool_call_id: tool_call_id
            .and_then(Value::as_str)
            .map_or_else(String::new, str::to_owned),
        approved: approved.and_then(Value::as_bool).unwrap_or(false),
        always_allow: always_allow.and_then(Value::as_bool).unwrap_or(false),
        run_id: None,
        resume_data: Value::Null,
    })
}

fn parse_suspension(body: Option<&Value>) -> Result<Parsed, Vec<Value>> {
    let Some(Value::Object(body)) = body else {
        return Err(vec![root_issue(body)]);
    };
    let mut issues = Vec::new();
    let tool_call_id = body.get("toolCallId");
    match tool_call_id {
        Some(value) if value.is_string() => {
            if value.as_str().is_some_and(str::is_empty) {
                issues.push(json!({"field":"toolCallId","message":"Too small: expected string to have >=1 characters"}));
            }
        }
        Some(value) => issues.push(type_issue("toolCallId", "string", Some(value))),
        None => issues.push(type_issue("toolCallId", "string", None)),
    }
    let run_id = body.get("runId");
    if run_id.is_some_and(|value| !value.is_string()) {
        issues.push(type_issue("runId", "string", run_id));
    } else if run_id.is_some_and(|value| value.as_str().is_some_and(str::is_empty)) {
        issues.push(
            json!({"field":"runId","message":"Too small: expected string to have >=1 characters"}),
        );
    }
    let resume_data = body.get("resumeData");
    if resume_data.is_none() {
        issues.push(json!({"field":"resumeData","message":"Invalid input: expected nonoptional, received undefined"}));
    }
    let request_context = body.get("requestContext");
    if request_context.is_some_and(|value| !value.is_object()) {
        issues.push(type_issue("requestContext", "record", request_context));
    }
    if !issues.is_empty() {
        return Err(issues);
    }
    Ok(Parsed {
        tool_call_id: tool_call_id
            .and_then(Value::as_str)
            .map_or_else(String::new, str::to_owned),
        approved: false,
        always_allow: false,
        run_id: run_id.and_then(Value::as_str).map(str::to_owned),
        resume_data: resume_data.cloned().unwrap_or(Value::Null),
    })
}

pub(super) async fn handle(
    registry: &Registry,
    storage: &ProjectReads,
    controller: &str,
    session_id: &str,
    route: &str,
    raw_body: Option<&[u8]>,
    headers: &HeaderMap,
) -> Response {
    let parsed_body = match gate_body(raw_body, headers) {
        BodyGate::TooLarge => {
            return native_json(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({"error":"Request body too large"}),
                headers,
            );
        }
        BodyGate::ParseError(message) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body","issues":[{"field":"body","message":message}]}),
                headers,
            );
        }
        BodyGate::Parsed(value) => value,
    };
    let parsed = match route {
        "tool-approval" => parse_approval(parsed_body.as_ref()),
        _ => parse_suspension(parsed_body.as_ref()),
    };
    let parsed = match parsed {
        Ok(parsed) => parsed,
        Err(issues) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body","issues":issues}),
                headers,
            );
        }
    };
    let controller = hono_decode_component(controller);
    if controller != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller),
            headers,
        );
    }
    let session_id = hono_decode_component(session_id);
    let hub = match registry.session_hub(storage, &session_id).await {
        Ok(Some(hub)) => hub,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                session_not_started(&session_id),
                headers,
            );
        }
        Err(CreateError::Denied) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Session not found"}),
                headers,
            );
        }
        Err(CreateError::Database(error)) => {
            tracing::error!(%error, "controller approval storage failed");
            let message = if route == "tool-approval" {
                "error responding to controller tool approval"
            } else {
                "error responding to controller tool suspension"
            };
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":message}),
                headers,
            );
        }
        Err(error) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":error.to_string()}),
                headers,
            );
        }
    };
    let Some(thread) = registry.thread_for_hub(&session_id, &hub).await else {
        let reason = if route == "tool-approval" {
            "not_pending"
        } else {
            "no_pending_suspension"
        };
        return native_json(
            StatusCode::OK,
            json!({"ok":false,"reason":reason}),
            headers,
        );
    };
    let (status, body, suspension_error) = if route == "tool-approval" {
        let (status, body) = approval_response(&hub, &parsed, &thread);
        if body["ok"].as_bool() == Some(true)
            && let Some(events) = registry.stream_for(&session_id).await
        {
            super::stream::clear_approval(&events, &thread, &parsed.tool_call_id);
        }
        (status, body, None)
    } else {
        let parked = hub
            .with_state(|state| {
                state.has_pending_suspension(
                    Some(parsed.tool_call_id.as_str()),
                    Some(&thread),
                    parsed.run_id.as_deref(),
                )
            })
            .unwrap_or(false);
        if !parked {
            restore_suspension(registry, storage, &hub, &session_id, &thread, &parsed).await;
        }
        suspension_response(&hub, &parsed, &thread)
    };
    if let Some(message) = suspension_error {
        emit_resume_error(registry, storage, &hub, &session_id, &thread, &parsed, message).await;
    }
    native_json(status, body, headers)
}

impl Registry {
    async fn thread_for_hub(&self, id: &str, hub: &Arc<ApprovalHub>) -> Option<String> {
        self.shard(id)
            .lock()
            .await
            .get(id)
            .filter(|session| Arc::ptr_eq(&session.hub, hub) && !session.thread.is_empty())
            .map(|session| session.thread.clone())
    }

    #[cfg(test)]
    pub(in crate::units) async fn live_gate(&self, id: &str) -> Option<Arc<ApprovalHub>> {
        self.shard(id)
            .lock()
            .await
            .get(id)
            .map(|session| Arc::clone(&session.hub))
    }

    pub(in crate::units) async fn answer_parked(
        &self,
        id: &str,
        requested: Option<&str>,
        decline: Option<&str>,
    ) -> Result<Option<(String, String)>, (StatusCode, String)> {
        let sessions = self.shard(id).lock().await;
        let Some(session) = sessions.get(id).filter(|s| !s.thread.is_empty()) else {
            return Ok(None);
        };
        let answered = session.hub.with_state(|state| {
            let mut waiting = state.parked();
            waiting.retain(|(call, _, thread, _, _)| {
                thread.as_deref() == Some(session.thread.as_str())
                    && requested.is_none_or(|target| target == call)
            });
            if waiting.is_empty() {
                return Ok(None);
            }
            if waiting.len() != 1 {
                let calls = waiting.iter().map(|(call, tool, ..)| format!("{tool}: {call}"))
                    .collect::<Vec<_>>().join(", ");
                return Err((StatusCode::CONFLICT, format!(
                    "This session waits on {} approvals ({calls}). Name the toolCallId to answer.", waiting.len()
                )));
            }
            let Some((call, tool, _, run, _)) = waiting.pop() else { return Ok(None); };
            let result = state.respond(ApprovalResponse {
                call: Some(&call),
                thread: Some(&session.thread),
                run: run.as_deref(),
                decision: Some(if decline.is_some() { "decline" } else { "approve" }),
                decline_reason: decline,
            });
            Ok((result["accepted"] == true).then_some((call, tool)))
        }).map_err(|cause| {
            tracing::error!(%cause, "Reading parked controller approvals failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal_error".to_owned())
        })??;
        if let Some((call, _)) = &answered
            && let Some(events) = &session.stream
        {
            super::stream::clear_approval(events, &session.thread, call);
        }
        Ok(answered)
    }
}

fn approval_response(hub: &ApprovalHub, parsed: &Parsed, thread: &str) -> (StatusCode, Value) {
    let decision = if !parsed.approved {
        "decline"
    } else if parsed.always_allow {
        "always_allow_category"
    } else {
        "approve"
    };
    let armed = match hub
        .with_state(|state| {
            state.is_armed(
                Some(parsed.tool_call_id.as_str()),
                Some(thread),
                None,
            )
        })
    {
        Ok(armed) => armed,
        Err(error) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":error.to_string()}),
            );
        }
    };
    if armed {
        let response = ApprovalResponse {
            decision: Some(decision),
            call: Some(parsed.tool_call_id.as_str()),
            thread: Some(thread),
            run: None,
            decline_reason: None,
        };
        match hub.respond_to_approval(response) {
            Ok(result) => {
                if result.get("accepted").and_then(Value::as_bool) != Some(true) {
                    let reason = result.get("reason").cloned().unwrap_or(Value::Null);
                    (StatusCode::OK, json!({"ok":false,"reason":reason}))
                } else {
                    (StatusCode::OK, json!({"ok":true}))
                }
            }
            Err(error) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":error.to_string()}),
            ),
        }
    } else {
        (StatusCode::OK, json!({"ok":false,"reason":"not_pending"}))
    }
}

fn suspension_response(
    hub: &ApprovalHub,
    parsed: &Parsed,
    thread: &str,
) -> (StatusCode, Value, Option<String>) {
    let run_id = parsed.run_id.as_deref();
    let claim = match hub
        .with_state(|state| {
            state.claim_suspension(
                Some(parsed.tool_call_id.as_str()),
                Some(thread),
                run_id,
            )
        })
    {
        Ok(claim) => claim,
        Err(error) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":error.to_string()}),
                None,
            );
        }
    };
    if claim.get("accepted").and_then(Value::as_bool) != Some(true) {
        let reason = claim.get("reason").cloned().unwrap_or(Value::Null);
        return (StatusCode::OK, json!({"ok":false,"reason":reason}), None);
    }
    let tool_name = match hub.with_state(|state| {
        state.suspension_tool_name(
            Some(parsed.tool_call_id.as_str()),
            Some(thread),
            run_id,
        )
    }) {
        Ok(Some(tool_name)) => tool_name,
        Ok(None) => {
            release_suspension_claim(hub, parsed, thread);
            return (
                StatusCode::OK,
                json!({"ok":false,"reason":"not_pending"}),
                None,
            );
        }
        Err(error) => {
            release_suspension_claim(hub, parsed, thread);
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":error.to_string()}),
                None,
            );
        }
    };
    if tool_name == "ask_user" && !resume_valid(&parsed.resume_data) {
        return (
            StatusCode::BAD_REQUEST,
            json!({"ok":false,"reason":"invalid_resume_data"}),
            Some(resume_error_message(&parsed.resume_data)),
        );
    }
    match hub.respond_to_suspension(
        parsed.resume_data.clone(),
        Some(parsed.tool_call_id.as_str()),
        Some(thread),
        run_id,
    ) {
        Ok(Some(_)) => (StatusCode::OK, json!({"ok":true}), None),
        Ok(None) => {
            release_suspension_claim(hub, parsed, thread);
            (
                StatusCode::OK,
                json!({"ok":false,"reason":"not_pending"}),
                None,
            )
        }
        Err(error) => {
            release_suspension_claim(hub, parsed, thread);
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":error.to_string()}),
                None,
            )
        }
    }
}

async fn restore_suspension(
    registry: &Registry,
    storage: &ProjectReads,
    hub: &Arc<ApprovalHub>,
    session_id: &str,
    thread: &str,
    parsed: &Parsed,
) {
    let (thread, resource) = {
        let sessions = registry.shard(session_id).lock().await;
        let Some(session) = sessions
            .get(session_id)
            .filter(|session| Arc::ptr_eq(&session.hub, hub) && session.thread == thread)
        else {
            return;
        };
        (thread.to_owned(), session.resource.clone())
    };
    let names = suspended_workflow_names(None);
    let rows = load_suspended_workflow_metadata(
        &storage.pool,
        SuspendedWorkflowFilter {
            workflow_names: &names,
            run_id: parsed.run_id.as_deref(),
            thread_id: Some(&thread),
            resource: SuspendedResource::Exact(&resource),
            ..Default::default()
        },
    )
    .await;
    let rows = match rows {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(%error, "controller suspension metadata read failed");
            return;
        }
    };
    let Some((run_id, tool_name)) = unique_suspended_call(&rows, &thread, &parsed.tool_call_id)
    else {
        return;
    };
    let sessions = registry.shard(session_id).lock().await;
    if sessions.get(session_id).is_some_and(|session| {
        Arc::ptr_eq(&session.hub, hub) && session.thread == thread && session.resource == resource
    }) && let Err(error) = hub.with_state(|state| {
        if !state
            .resumes()
            .iter()
            .any(|resume| resume.call == parsed.tool_call_id && resume.run == run_id)
        {
            state.register_suspension_named(&parsed.tool_call_id, &thread, run_id, &tool_name);
        }
    }) {
        tracing::error!(%error, "controller suspension registration failed");
    }
}

fn unique_suspended_call<'a>(
    rows: &'a [SuspendedWorkflowRow],
    thread: &str,
    tool_call_id: &str,
) -> Option<(&'a str, String)> {
    let mut matched = None;
    for row in rows {
        if row.thread_id != thread || !matches_suspended_agent_thread(&row.snapshot, thread) {
            continue;
        }
        let mut ambiguous = false;
        collect_suspended_calls(&row.snapshot, |call, tool_name, requires_approval| {
            if !requires_approval && !tool_name.is_empty() && call == Some(tool_call_id) {
                if matched.is_some() {
                    ambiguous = true;
                } else {
                    matched = Some((row.run_id.as_str(), tool_name.to_owned()));
                }
            }
        });
        if ambiguous {
            return None;
        }
    }
    matched
}

fn matches_suspended_agent_thread(snapshot: &Value, thread: &str) -> bool {
    snapshot_agent_id(snapshot) == Some("code-agent")
        && snapshot_memory_info(snapshot)
            .and_then(|memory| memory.get("threadId"))
            .and_then(Value::as_str)
            == Some(thread)
}

async fn emit_resume_error(
    registry: &Registry,
    storage: &ProjectReads,
    hub: &Arc<ApprovalHub>,
    session_id: &str,
    thread: &str,
    parsed: &Parsed,
    message: String,
) {
    let events = match registry.open_stream(storage, session_id).await {
        Ok(Some(events)) => events,
        Ok(None) | Err(_) => {
            release_suspension_claim(hub, parsed, thread);
            return;
        }
    };
    let event = json!({
        "type": "error",
        "error": {
            "name": "Error",
            "message": message
        }
    });
    let hub = Arc::clone(hub);
    let tool_call_id = parsed.tool_call_id.clone();
    let thread = thread.to_owned();
    let run_id = parsed.run_id.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        super::stream::publish_model_events(&events, [event]);
        release_suspension_claim_by_id(&hub, &tool_call_id, &thread, run_id.as_deref());
    });
}

fn release_suspension_claim(hub: &ApprovalHub, parsed: &Parsed, thread: &str) {
    release_suspension_claim_by_id(
        hub,
        &parsed.tool_call_id,
        thread,
        parsed.run_id.as_deref(),
    );
}

fn release_suspension_claim_by_id(
    hub: &ApprovalHub,
    tool_call_id: &str,
    thread: &str,
    run_id: Option<&str>,
) {
    if let Err(error) = hub.with_state(|state| {
        state.release_suspension_claim(Some(tool_call_id), Some(thread), run_id)
    }) {
        tracing::error!(%error, "controller suspension claim release failed");
    }
}

fn snapshot_agent_id(snapshot: &Value) -> Option<&str> {
    let context = snapshot.get("context")?;
    if let Some(steps) = context.as_object() {
        for step in steps.values() {
            if step.get("status").and_then(Value::as_str) == Some("suspended") {
                let agent_id = step
                    .pointer("/suspendPayload/__agentId")
                    .and_then(Value::as_str);
                if agent_id.is_some() {
                    return agent_id;
                }
            }
        }
    }
    context.pointer("/input/agentId").and_then(Value::as_str)
}

fn snapshot_memory_info(snapshot: &Value) -> Option<&Value> {
    let context = snapshot.get("context")?;
    if let Some(steps) = context.as_object() {
        for step in steps.values() {
            if step.get("status").and_then(Value::as_str) == Some("suspended")
                && step.pointer("/suspendPayload/__streamState").is_some()
            {
                return step.pointer("/suspendPayload/__streamState/messageList/memoryInfo");
            }
        }
    }
    context
        .pointer("/input/messageListState/memoryInfo")
        .filter(|memory| memory.is_object())
}

fn is_suspended_iteration(entry: &Value) -> bool {
    entry.get("status").and_then(Value::as_str) == Some("suspended")
        && entry.get("suspendPayload").is_some()
}

fn collect_suspended_calls(snapshot: &Value, mut emit: impl FnMut(Option<&str>, &str, bool)) {
    let Some(context) = snapshot.get("context").and_then(Value::as_object) else {
        return;
    };
    for step in context.values() {
        if step.get("status").and_then(Value::as_str) != Some("suspended") {
            continue;
        }
        let Some(payload) = step.get("suspendPayload") else {
            continue;
        };
        let iterations: Vec<&Value> = match payload.pointer("/__workflow_meta/foreachOutput") {
            Some(Value::Array(entries)) => entries
                .iter()
                .filter(|entry| is_suspended_iteration(entry))
                .collect(),
            Some(Value::Object(entries)) => entries
                .values()
                .filter(|entry| is_suspended_iteration(entry))
                .collect(),
            _ => Vec::new(),
        };
        if iterations.is_empty() {
            collect_from_payload(payload, &mut emit);
        } else {
            for iteration in iterations {
                if let Some(inner) = iteration.get("suspendPayload") {
                    collect_from_payload(inner, &mut emit);
                }
            }
        }
    }
}

fn collect_from_payload(payload: &Value, emit: &mut impl FnMut(Option<&str>, &str, bool)) {
    if let Some(approval) = payload.get("requireToolApproval") {
        emit(
            approval.get("toolCallId").and_then(Value::as_str),
            approval
                .get("toolName")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            true,
        );
        return;
    }
    if payload.get("type").and_then(Value::as_str) == Some("approval")
        && payload.get("toolCallId").is_some()
    {
        emit(
            payload.get("toolCallId").and_then(Value::as_str),
            payload
                .get("toolName")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            true,
        );
        return;
    }
    if payload.get("toolCallSuspended").is_some()
        || payload.get("toolName").is_some()
        || payload.get("toolCallId").is_some()
    {
        emit(
            payload.get("toolCallId").and_then(Value::as_str),
            payload
                .get("toolName")
                .and_then(Value::as_str)
                .unwrap_or_default(),
            false,
        );
    }
}

fn resume_valid(data: &Value) -> bool {
    data.is_string()
        || data
            .as_array()
            .is_some_and(|items| items.iter().all(Value::is_string))
}

fn resume_error_message(data: &Value) -> String {
    format!(
        "Agent \"Code Agent\" resumeStream() received resume data that does not match the resumeSchema of tool \"ask_user\". The run is still suspended. Tool input validation failed for ask_user. Please fix the following errors and try again:\n- root: Invalid input\n\nProvided arguments: {}",
        truncate_for_logging(data)
    )
}

fn truncate_for_logging(data: &Value) -> String {
    let Ok(stringified) = serde_json::to_string_pretty(data) else {
        return "[Unable to serialize data]".to_owned();
    };
    if stringified.len() <= 200 {
        return stringified;
    }
    let mut truncated: String = stringified.chars().take(200).collect();
    truncated.push_str("... (truncated)");
    truncated
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::units::factory_scarlett_api_agent_controller::test_support::{registry, storage_at};
    use axum::body::to_bytes;
    use replay_db_rs::{ReplayDb, ToolPaths};

    

    

    fn parked_hub() -> ApprovalHub {
        let hub = ApprovalHub::default();
        hub.with_state(|state| {
            state.arm(
                "call_parked",
                "create-workflow",
                "session",
                "run",
                &json!({"request":"oracle:"}),
            );
            state.register_suspension("call_suspended", "session", "run");
        })
        .expect("hub parks");
        hub
    }

    async fn submit_stored_response(
        registry: &Registry,
        storage: &ProjectReads,
    ) -> Result<Value, Box<dyn std::error::Error>> {
        let mut headers = HeaderMap::new();
        headers.insert(header::CONTENT_TYPE, "application/json".parse()?);
        let response = handle(
            registry,
            storage,
            "code",
            "ts-glm-r1",
            "tool-suspension",
            Some(br#"{"toolCallId":"ts-glm-call-1","runId":"ts-glm-r1-run-1","resumeData":"yes"}"#),
            &headers,
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        Ok(serde_json::from_slice(
            &to_bytes(response.into_body(), 4096).await?,
        )?)
    }

    async fn seed_native_suspension(
        pool: &sqlx::PgPool,
        workflow: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(r#"
            WITH inserted AS (
                INSERT INTO public.scarlett_workflow_runs
                    (workflow_name, run_id, "resourceId", "threadId", status, header, "lastSeq", "startStateSeq",
                     "stateShared", "stateSeq", "statePatchCount", "statePatchBytes", "runToken",
                     "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
                VALUES ($1, 'ts-glm-r1-run-1', 'local', 'ts-glm-r1', 'suspended', '{"status":"suspended"}',
                        2, 0, false, 0, 0, 0, 'native-token', now(), now(), now(), now())
                RETURNING workflow_name, run_id
            )
            INSERT INTO public.scarlett_workflow_run_entries
                (workflow_name, run_id, seq, kind, step_id, payload)
            SELECT workflow_name, run_id, step.seq, 'step', step.id, step.payload
            FROM inserted CROSS JOIN (VALUES
                (1, 'input', '{"agentId":"code-agent"}'::jsonb),
                (2, 'step-1', '{"status":"suspended","suspendPayload":{"toolCallId":"ts-glm-call-1",
                     "toolName":"ask_user","__streamState":{"messageList":{"memoryInfo":{"threadId":"ts-glm-r1"}}}}}'::jsonb)
            ) step(seq, id, payload)
        "#)
        .bind(workflow)
        .execute(pool)
        .await?;
        Ok(())
    }

    #[tokio::test]
    async fn suspension_restoration_requires_one_native_match_across_loop_workflows()
    -> Result<(), Box<dyn std::error::Error>> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let storage = storage_at(&db.url());
        crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
        db.apply(include_str!(
            "../../../../rust/parity/sql/factory-controller-tool-suspension-glm-fixtures.sql"
        ))
        .await?;
        let missing = json!({"ok":false,"reason":"no_pending_suspension"});
        let hub_registry = registry();
        let stored_only = json!({"status":"suspended","context":{
            "input":{"messageListState":{"memoryInfo":{"threadId":"thread-a","resourceId":"local"}}},
            "step":{"status":"suspended","suspendPayload":{"toolCallId":"call-a","toolName":"ask_user"}}
        }});
        let row = SuspendedWorkflowRow {
            workflow_name: "agentic-loop".to_owned(),
            run_id: "run-a".to_owned(),
            resource_id: Some("local".to_owned()),
            thread_id: "thread-b".to_owned(),
            updated_at_ms: Some(1),
            snapshot: stored_only,
        };
        assert!(unique_suspended_call(&[row], "thread-a", "call-a").is_none());
        assert_eq!(
            submit_stored_response(&hub_registry, &storage).await?,
            missing
        );

        seed_native_suspension(&storage.pool, "agentic-loop").await?;
        seed_native_suspension(&storage.pool, "durable-agentic-loop").await?;
        assert_eq!(
            submit_stored_response(&hub_registry, &storage).await?,
            missing
        );

        sqlx::query(
            r#"DELETE FROM public.scarlett_workflow_runs
            WHERE workflow_name = 'agentic-loop' AND run_id = 'ts-glm-r1-run-1'"#,
        )
        .execute(&storage.pool)
        .await?;
        sqlx::query(
            r#"UPDATE public.scarlett_workflow_runs SET "threadId" = 'other-thread'
            WHERE workflow_name = 'durable-agentic-loop' AND run_id = 'ts-glm-r1-run-1'"#,
        )
        .execute(&storage.pool)
        .await?;
        assert_eq!(
            submit_stored_response(&hub_registry, &storage).await?,
            missing
        );
        sqlx::query(
            r#"UPDATE public.scarlett_workflow_runs SET "threadId" = 'ts-glm-r1'
            WHERE workflow_name = 'durable-agentic-loop' AND run_id = 'ts-glm-r1-run-1'"#,
        )
        .execute(&storage.pool)
        .await?;
        assert_eq!(
            submit_stored_response(&hub_registry, &storage).await?,
            json!({"ok":true})
        );
        Ok(())
    }

    

    #[test]
    fn approval_and_suspension_responses_are_scoped_to_the_session_thread() {
        let hub = parked_hub();
        let approval = Parsed {
            tool_call_id: "call_parked".to_owned(),
            approved: true,
            always_allow: false,
            run_id: None,
            resume_data: Value::Null,
        };
        assert_eq!(
            approval_response(&hub, &approval, "other-session-thread").1,
            json!({"ok":false,"reason":"not_pending"})
        );

        let suspension = Parsed {
            tool_call_id: "call_suspended".to_owned(),
            approved: false,
            always_allow: false,
            run_id: Some("run".to_owned()),
            resume_data: json!("yes"),
        };
        assert_eq!(
            suspension_response(&hub, &suspension, "other-session-thread").1,
            json!({"ok":false,"reason":"no_pending_suspension"})
        );
    }

    #[test]
    fn invalid_ask_user_resume_is_rejected_and_its_claim_can_be_released() {
        let hub = ApprovalHub::default();
        hub.with_state(|state| {
            state.register_suspension_named("ask", "session", "run", "ask_user");
        })
        .expect("ask_user suspension registers");
        let parsed = Parsed {
            tool_call_id: "ask".to_owned(),
            approved: false,
            always_allow: false,
            run_id: Some("run".to_owned()),
            resume_data: json!({"unexpected":"object"}),
        };

        let (status, body, error) = suspension_response(&hub, &parsed, "session");

        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body, json!({"ok":false,"reason":"invalid_resume_data"}));
        assert!(error.is_some());
        assert_eq!(
            hub.with_state(|state| state.claim_suspension(Some("ask"), Some("session"), Some("run")))
                .expect("claim state is readable")["reason"],
            "not_pending"
        );
        assert!(hub
            .with_state(|state| state.resumes().is_empty())
            .expect("resume state is readable"));
        release_suspension_claim(&hub, &parsed, "session");
        assert_eq!(
            hub.with_state(|state| state.claim_suspension(Some("ask"), Some("session"), Some("run")))
                .expect("released claim is claimable")["accepted"],
            true
        );
    }

    #[tokio::test]
    async fn failed_resume_error_stream_open_releases_the_suspension_claim() {
        let registry = registry();
        let storage = storage_at(
            "postgres://factory:password@127.0.0.1:1/unavailable?connect_timeout=1",
        );
        let hub = Arc::new(ApprovalHub::default());
        hub.with_state(|state| {
            state.register_suspension_named("ask", "thread", "run", "ask_user");
        })
        .expect("ask_user suspension registers");
        let parsed = Parsed {
            tool_call_id: "ask".to_owned(),
            approved: false,
            always_allow: false,
            run_id: Some("run".to_owned()),
            resume_data: json!({}),
        };
        let (_, _, message) = suspension_response(&hub, &parsed, "thread");

        emit_resume_error(
            &registry,
            &storage,
            &hub,
            "missing-session",
            "thread",
            &parsed,
            message.unwrap_or_default(),
        )
        .await;

        assert_eq!(
            hub.with_state(|state| state.claim_suspension(Some("ask"), Some("thread"), Some("run")))
                .expect("claim state is readable")["accepted"],
            true
        );
    }

    #[test]
    fn closed_hub_rejects_a_claimed_suspension_without_acknowledging_it() {
        let hub = parked_hub();
        hub.close().expect("hub closes");
        let resume = Parsed {
            tool_call_id: "call_suspended".to_owned(),
            approved: false,
            always_allow: false,
            run_id: Some("run".to_owned()),
            resume_data: json!("yes"),
        };

        let (status, body, error) = suspension_response(&hub, &resume, "session");

        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!({"ok":false,"reason":"not_pending"}));
        assert_eq!(error, None);
    }
}
