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
    let run_id = body.get("runId");
    if run_id.is_some_and(|value| !value.is_string()) {
        issues.push(type_issue("runId", "string", run_id));
    } else if run_id.is_some_and(|value| value.as_str().is_some_and(str::is_empty)) {
        issues.push(
            json!({"field":"runId","message":"Too small: expected string to have >=1 characters"}),
        );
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
        run_id: run_id.and_then(Value::as_str).map(str::to_owned),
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

#[allow(clippy::too_many_arguments)]
pub(super) async fn handle(
    runtime: Option<&super::turn::TurnRuntime>,
    registry: &Registry,
    storage: &ProjectReads,
    controller: &str,
    session_id: &str,
    route: &str,
    raw_body: Option<&[u8]>,
    headers: &HeaderMap,
    scope: Option<&crate::units::contract::ProjectScope>,
    reviewer: Option<&str>,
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
    let mut parsed = match parsed {
        Ok(parsed) => parsed,
        Err(issues) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body","issues":issues}),
                headers,
            );
        }
    };
    if route == "tool-suspension" && let Some(data) = parsed.resume_data.as_object_mut() {
        data.remove("_reviewer");
        if let Some(reviewer) = reviewer {
            data.insert("_reviewer".to_owned(), Value::String(reviewer.to_owned()));
        }
    }
    let controller = hono_decode_component(controller);
    if controller != "code" {
        return native_json(
            StatusCode::NOT_FOUND,
            controller_not_found(&controller),
            headers,
        );
    }
    let session_id = hono_decode_component(session_id);
    let _transition = registry.transition_guard(&session_id).await;
    let hub = match registry.session_hub_in(storage, &session_id, scope).await {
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
    let thread = registry.thread_for_hub(&session_id, &hub).await;
    if super::thread_header_mismatch(headers, thread.as_deref()) {
        return super::thread_conflict(headers);
    }
    let Some(thread) = thread else {
        let reason = if route == "tool-approval" {
            "not_pending"
        } else {
            "no_pending_suspension"
        };
        return native_json(StatusCode::OK, json!({"ok":false,"reason":reason}), headers);
    };
    if let Some(runtime) = runtime
        && let Some(resource) = registry.resource_for(&session_id).await
    {
        let response = durable_response(
            runtime,
            registry,
            storage,
            &session_id,
            &resource,
            &thread,
            route,
            &parsed,
            &hub,
        )
        .await;
        match response {
            Ok(Some((status, body, message))) => {
                if let Some(message) = message {
                    emit_resume_error(registry, storage, &hub, &session_id, &thread, message).await;
                }
                if body["ok"] == true
                    && let Some(events) = registry.stream_for(&session_id).await
                {
                    super::stream::clear_approval(&events, &thread, &parsed.tool_call_id);
                }
                return native_json(status, body, headers);
            }
            Ok(None) => {}
            Err(error) => {
                tracing::error!(%error, "controller wait response failed");
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"controller wait response failed"}),
                    headers,
                );
            }
        }
    }
    let (status, body, suspension_error) = if route == "tool-approval" {
        let granted_tool = hub.with_state(|state| {
            state
                .approval_tool_name(
                    Some(parsed.tool_call_id.as_str()),
                    Some(thread.as_str()),
                    parsed.run_id.as_deref(),
                )
                .map(str::to_owned)
        });
        let (status, body) = approval_response(&hub, &parsed, &thread);
        if body["ok"].as_bool() == Some(true)
            && parsed.always_allow
            && let Some(resource) = registry.resource_for(&session_id).await
        {
            if let Ok(Some(tool)) = granted_tool
                && let Err(error) = super::turn::tool_grants::persist_approval(
                    &storage.pool,
                    &resource,
                    &thread,
                    &tool,
                    true,
                )
                .await
            {
                tracing::error!(%error, "controller tool grant storage failed");
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"error responding to controller tool approval"}),
                    headers,
                );
            }
        }
        if body["ok"].as_bool() == Some(true) {
            let sessions = registry.shard(&session_id).lock().await;
            if let Some(session) = sessions.get(&*session_id)
                && Arc::ptr_eq(&session.hub, &hub)
                && session.thread == thread
                && let Some(events) = &session.stream
            {
                super::stream::clear_approval(events, &thread, &parsed.tool_call_id);
            }
        }
        (status, body, None)
    } else {
        let response = suspension_response(&hub, &parsed, &thread);
        if response.1["ok"] == true
            && let Some(events) = registry.stream_for(&session_id).await
        {
            super::stream::clear_approval(&events, &thread, &parsed.tool_call_id);
        }
        response
    };
    if let Some(message) = suspension_error {
        emit_resume_error(registry, storage, &hub, &session_id, &thread, message).await;
    }
    native_json(status, body, headers)
}

#[allow(clippy::too_many_arguments)]
async fn durable_response(
    runtime: &super::turn::TurnRuntime,
    registry: &Registry,
    storage: &ProjectReads,
    session: &str,
    resource: &str,
    thread: &str,
    route: &str,
    parsed: &Parsed,
    hub: &ApprovalHub,
) -> Result<Option<(StatusCode, Value, Option<String>)>, sqlx::Error> {
    use scarlett_runtime::turn::{
        approval_park::DEFAULT_DECLINE_REASON,
        controller_turn::{WaitAnswer, WaitKind},
    };
    let Some(wait) = super::pending::Wait::load(&storage.pool, resource, thread).await? else {
        return Ok(None);
    };
    let interactive = matches!(&wait.kind.0, WaitKind::Interactive(_) | WaitKind::InteractiveSchema { .. });
    let not_pending = || {
        Some((
            StatusCode::OK,
            json!({"ok":false,"reason":if route == "tool-approval" { "not_pending" } else { "no_pending_suspension" }}),
            None,
        ))
    };
    if wait.session_id != session
        || wait.call_id != parsed.tool_call_id
        || parsed
            .run_id
            .as_ref()
            .is_some_and(|run| run != &wait.run_id)
        || interactive != (route == "tool-suspension")
    {
        return Ok(not_pending());
    }
    let live = hub
        .with_state(|state| {
            if interactive {
                state
                    .suspension_tool_name(Some(&wait.call_id), Some(thread), Some(&wait.run_id))
                    .is_some()
            } else {
                state.is_armed(Some(&wait.call_id), Some(thread), Some(&wait.run_id))
            }
        })
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
    if !live
        && (wait.phase == "interrupted"
            || (wait.dispatched || wait.phase == "executing")
                && wait.owner_id != registry.wait_owner)
    {
        return Ok(Some((
            StatusCode::OK,
            json!({"ok":false,"reason":"interrupted"}),
            None,
        )));
    }
    if !live && wait.owner_id == registry.wait_owner {
        return Ok(not_pending());
    }
    let answer = if interactive {
        let schema = match &wait.kind.0 { WaitKind::InteractiveSchema { schema, .. } => Some(schema), _ => None };
        if let Some(message) = invalid_resume_schema(schema, &parsed.resume_data).or_else(|| invalid_resume(&wait.tool_name, &parsed.resume_data)) {
            return Ok(Some((
                StatusCode::BAD_REQUEST,
                json!({"ok":false,"reason":"invalid_resume_data"}),
                Some(message),
            )));
        }
        WaitAnswer::Interactive(parsed.resume_data.clone())
    } else if parsed.approved {
        if parsed.always_allow {
            WaitAnswer::AlwaysApproved
        } else {
            WaitAnswer::Approved
        }
    } else {
        WaitAnswer::Denied(DEFAULT_DECLINE_REASON.to_owned())
    };
    if !(wait.answer(&storage.pool, &answer).await?
        || !live
            && wait.phase == "answered"
            && wait.answer.as_ref() == serde_json::to_value(&answer).ok().as_ref())
    {
        return Ok(not_pending());
    }
    if matches!(answer, WaitAnswer::AlwaysApproved) {
        super::turn::tool_grants::persist_approval(
            &storage.pool,
            resource,
            thread,
            &wait.tool_name,
            true,
        )
        .await
        .map_err(sqlx::Error::from)?;
    }
    if live {
        return Ok(None);
    }
    match runtime.resume_wait(registry, storage, wait, answer).await {
        Ok(()) => Ok(Some((StatusCode::OK, json!({"ok":true}), None))),
        Err(error) => {
            tracing::warn!(%error, "durable controller wait could not resume");
            Ok(Some((
                StatusCode::CONFLICT,
                json!({"ok":false,"reason":"resume_unavailable"}),
                None,
            )))
        }
    }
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

    async fn durable_parked_answer(
        &self,
        storage: &ProjectReads,
        runtime: &super::turn::TurnRuntime,
        id: &str,
        requested: Option<&str>,
        decline: Option<&str>,
    ) -> Result<Option<Option<(String, String)>>, Box<dyn std::error::Error + Send + Sync>> {
        use scarlett_runtime::turn::{
            approval_park::DEFAULT_DECLINE_REASON,
            controller_turn::{WaitAnswer, WaitKind},
        };
        let Some(hub) = self.session_hub(storage, id).await? else {
            return Ok(Some(None));
        };
        let Some(thread) = self.thread_for_hub(id, &hub).await else {
            return Ok(Some(None));
        };
        let Some(resource) = self.resource_for(id).await else {
            return Ok(Some(None));
        };
        let Some(wait) = super::pending::Wait::load(&storage.pool, &resource, &thread).await?
        else {
            return Ok(None);
        };
        if wait.session_id != id
            || !matches!(wait.kind.0, WaitKind::Approval)
            || requested.is_some_and(|call| call != wait.call_id)
        {
            return Ok(Some(None));
        }
        let live = hub.with_state(|state| {
            state.is_armed(Some(&wait.call_id), Some(&thread), Some(&wait.run_id))
        })?;
        if !live
            && (wait.dispatched || wait.phase == "executing" || wait.owner_id == self.wait_owner)
        {
            return Ok(Some(None));
        }
        let answer = match decline {
            Some(reason) => WaitAnswer::Denied(
                if reason.trim().is_empty() {
                    DEFAULT_DECLINE_REASON
                } else {
                    reason
                }
                .to_owned(),
            ),
            None => WaitAnswer::Approved,
        };
        if !(wait.answer(&storage.pool, &answer).await?
            || !live
                && wait.phase == "answered"
                && wait.answer.as_ref() == Some(&serde_json::to_value(&answer)?))
        {
            return Ok(Some(None));
        }
        if live {
            return Ok(None);
        }
        let result = (wait.call_id.clone(), wait.tool_name.clone());
        if let Err(error) = runtime.resume_wait(self, storage, wait, answer).await {
            tracing::warn!(%error, "parked controller approval cannot resume");
            return Ok(Some(None));
        }
        Ok(Some(Some(result)))
    }

    pub(in crate::units) async fn answer_parked(
        &self,
        storage: &ProjectReads,
        runtime: Option<&super::turn::TurnRuntime>,
        id: &str,
        requested: Option<&str>,
        decline: Option<&str>,
    ) -> Result<Option<(String, String)>, (StatusCode, String)> {
        let _transition = self.transition_guard(id).await;
        if let Some(runtime) = runtime {
            match self
                .durable_parked_answer(storage, runtime, id, requested, decline)
                .await
            {
                Ok(Some(result)) => return Ok(result),
                Ok(None) => {}
                Err(error) => {
                    tracing::error!(%error, "parked controller approval recovery failed");
                    return Err((
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "internal_error".to_owned(),
                    ));
                }
            }
        }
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
    let armed = match hub.with_state(|state| {
        state.is_armed(
            Some(parsed.tool_call_id.as_str()),
            Some(thread),
            parsed.run_id.as_deref(),
        )
    }) {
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
            run: parsed.run_id.as_deref(),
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
    let call = Some(parsed.tool_call_id.as_str());
    let thread = Some(thread);
    let run = parsed.run_id.as_deref();
    match hub.with_state(|state| {
        let Some(name) = state.suspension_tool_name(call, thread, run) else {
            return (
                StatusCode::OK,
                json!({"ok":false,"reason":"no_pending_suspension"}),
                None,
            );
        };
        if let Some(message) = invalid_resume_schema(state.suspension_resume_schema(call, thread, run), &parsed.resume_data).or_else(|| invalid_resume(&name, &parsed.resume_data)) {
            return (
                StatusCode::BAD_REQUEST,
                json!({"ok":false,"reason":"invalid_resume_data"}),
                Some(message),
            );
        }
        match state.respond_to_suspension(parsed.resume_data.clone(), call, thread, run) {
            Some(_) => (StatusCode::OK, json!({"ok":true}), None),
            None => (
                StatusCode::OK,
                json!({"ok":false,"reason":"not_pending"}),
                None,
            ),
        }
    }) {
        Ok(response) => response,
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":error.to_string()}),
            None,
        ),
    }
}

async fn emit_resume_error(
    registry: &Registry,
    storage: &ProjectReads,
    hub: &Arc<ApprovalHub>,
    session_id: &str,
    thread: &str,
    message: String,
) {
    let scoped_events = {
        let mut sessions = registry.shard(session_id).lock().await;
        match super::lifecycle::resume_session(&mut sessions, storage, session_id).await {
            Ok(Some(session)) if Arc::ptr_eq(&session.hub, hub) && session.thread == thread => {
                session
                    .events(&storage.pool, session_id, &registry.wait_owner)
                    .await
                    .ok()
                    .map(|events| (events, session.resource.clone()))
            }
            _ => None,
        }
    };
    if let Some((events, resource)) = scoped_events {
        super::stream::publish_notice(
            &events,
            &resource,
            thread,
            json!({
                "type":"error","error":{"name":"Error","message":message}
            }),
        );
    }
}

fn invalid_resume_schema(schema: Option<&Value>, data: &Value) -> Option<String> {
    let mut data = data.clone();
    if let Some(fields) = data.as_object_mut() {
        fields.remove("_reviewer");
    }
    schema.filter(|schema| !crate::units::json_schema::matches_schema(&data, schema))
        .map(|_| "Resume data does not match the tool schema; the run remains suspended.".to_owned())
}

fn invalid_resume(name: &str, data: &Value) -> Option<String> {
    match name {
        "ask_user" if !resume_valid(data) => Some(resume_error_message(data)),
        "submit_plan"
            if !matches!(data["action"].as_str(), Some("approved" | "rejected"))
                || data.get("feedback").is_some_and(|value| !value.is_string())
                || data.get("answers").is_some_and(|answers| {
                    !scarlett_core::contracts::open_decisions::valid_answers(answers)
                }) =>
        {
            Some(format!("Invalid answer for {name}."))
        }
        _ => None,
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
#[path = "controller_resume_schema_tests.rs"]
mod resume_schema_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::units::agent_controller::test_support::{registry, storage_at};
    use axum::body::to_bytes;
    use replay_db_rs::{ReplayDb, ToolPaths};

    #[tokio::test]
    async fn saved_snapshot_without_a_running_waiter_does_not_acknowledge_resume()
    -> Result<(), Box<dyn std::error::Error>> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let storage = storage_at(&db.url());
        let mut connection = storage.pool.acquire().await?;
        crate::fresh_schema::ensure_public_schema(&mut connection).await?;
        drop(connection);
        super::super::lifecycle::ensure_thread(&storage.pool, "ts-glm-r1", "local", "").await?;
        seed_native_suspension(&storage.pool, "agent-loop").await?;
        let body = submit_stored_response(&registry(), &storage).await?;
        assert_eq!(body, json!({"ok":false,"reason":"no_pending_suspension"}));
        Ok(())
    }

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
            None,
            registry,
            storage,
            "code",
            "ts-glm-r1",
            "tool-suspension",
            Some(br#"{"toolCallId":"ts-glm-call-1","runId":"ts-glm-r1-run-1","resumeData":"yes"}"#),
            &headers,
            None,
            None,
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
    fn invalid_ask_user_resume_does_not_block_a_valid_answer() {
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
        let valid = Parsed {
            resume_data: json!("yes"),
            ..parsed
        };
        assert_eq!(
            suspension_response(&hub, &valid, "session").1,
            json!({"ok":true})
        );
        assert_eq!(suspension_response(&hub, &valid, "session").1["ok"], false);
    }

    #[test]
    fn stale_run_cannot_answer_reused_call_and_older_answer_requires_a_unique_match() {
        let hub = ApprovalHub::default();
        hub.with_state(|state| {
            state.register_suspension_named("x", "thread", "old", "ask_user");
            state.cancel(&scarlett_runtime::turn::approval_park::GateScope {
                call: None,
                thread: scarlett_runtime::turn::approval_park::Field::Is("thread"),
                run: scarlett_runtime::turn::approval_park::Field::Is("old"),
            });
            state.register_suspension_named("x", "thread", "new", "ask_user");
        })
        .unwrap();
        let mut request = parse_suspension(Some(
            &json!({"toolCallId":"x","runId":"old","resumeData":"yes"}),
        ))
        .unwrap();
        assert_eq!(suspension_response(&hub, &request, "thread").1["ok"], false);
        hub.with_state(|state| {
            assert!(state.has_pending_suspension(Some("x"), Some("thread"), Some("new")));
            state.register_suspension_named("x", "thread", "another", "ask_user");
        })
        .unwrap();
        request.run_id = None;
        assert_eq!(suspension_response(&hub, &request, "thread").1["ok"], false);
        request.run_id = Some("another".into());
        assert_eq!(suspension_response(&hub, &request, "thread").1["ok"], true);
        request.run_id = None;
        assert_eq!(suspension_response(&hub, &request, "thread").1["ok"], true);
    }

    #[tokio::test]
    async fn failed_resume_error_stream_open_does_not_block_the_suspension() {
        let registry = registry();
        let storage =
            storage_at("postgres://factory:password@127.0.0.1:1/unavailable?connect_timeout=1");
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
            message.unwrap_or_default(),
        )
        .await;

        assert_eq!(
            hub.with_state(|state| state.claim_suspension(
                Some("ask"),
                Some("thread"),
                Some("run")
            ))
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
