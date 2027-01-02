use super::{ProjectReads, ToolPolicy, memory, queue, stored, stream};
use crate::units::{
    health,
    request_auth::{RequestAuth, resolve_request_auth},
    request_gate, agents as agents,
    workflows::dynamic,
    workflow_dynamic_invoke as invoke, native_json, native_raw_json,
};
use axum::{
    body::Body,
    extract::{Extension, Path, Request},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header, request::Parts},
    response::Response,
};
use serde_json::{Value, json};
use std::{collections::VecDeque, convert::Infallible};
const MEMORY_REQUIRED: &str = "Memory is required for the agent network to function properly. Please configure memory for the agent.";
const RESOURCE_REQUIRED: &str = "A resource ID is required when using memory. Provide memory.resource in the request body, or configure server auth with mapUserToResourceId to derive it from the authenticated user.";
const MAX_ITERATIONS: usize = 10;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(in crate::units) struct PendingTool {
    decision: Value,
    results: Vec<Value>,
    tool: String,
}

struct Network {
    storage: ProjectReads,
    auth: RequestAuth,
    scope: scarlett_runtime::pg::memory_api::MemoryScope,
    parts: Parts,
    input: Value,
    agent_id: String,
    root: Value,
    model: String,
    primitives: serde_json::Map<String, Value>,
    task: String,
    thread: String,
    resource: String,
    read_only: bool,
    run_id: String,
    limit: usize,
    results: Vec<Value>,
    write_memory: bool,
    events: VecDeque<Value>,
    prefetched: Option<String>,
    pending: Option<Value>,
    approval_claim: Option<String>,
    execution_claim: Option<String>,
    approval_call_id: Option<String>,
    execution_unresolved: bool,
    pending_cursor: Option<super::approval::Cursor>,
    terminal_memory: Option<String>,
    journal: Option<super::super::agent_lifecycle_runtime::Journal>,
    finished: bool,
}

pub(in crate::units) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    if request.method() == Method::OPTIONS {
        return health::options(request.headers());
    }
    if request.method() != Method::POST {
        return request_gate::not_found(&request);
    }
    let Ok(auth) = resolve_request_auth(&request) else {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    };
    let (request, input) =
        match agents::validate_capped_agent_execution_body(request, 4_718_592).await {
            Ok(parsed) => parsed,
            Err(response) => return response,
        };
    let (parts, _) = request.into_parts();
    run(storage, auth, parts, agent_id, input, None).await
}

pub(in crate::units) async fn decide(
    Extension(storage): Extension<ProjectReads>,
    Path(agent): Path<String>,
    request: Request,
) -> Response {
    let action = super::parse_path(request.uri().path()).map(|(_, action)| action);
    let approved = match action {
        Some("approve-network-tool-call") => Some(true),
        Some("decline-network-tool-call") => Some(false),
        Some("network/approval") => None,
        _ => return super::plain_not_found(request.headers()),
    };
    decide_inner(storage, agent, request, approved).await
}

async fn decide_inner(
    storage: ProjectReads,
    agent: String,
    request: Request,
    path_decision: Option<bool>,
) -> Response {
    use super::approval::{ClaimError, claim};
    let Ok(auth) = resolve_request_auth(&request) else {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    };
    let (parts, body) = request.into_parts();
    let Some(tenant) = parts
        .extensions
        .get::<super::super::contract::ProjectScope>()
        .map(|scope| {
            scarlett_runtime::pg::memory_api::MemoryScope::new(scope.org_id(), scope.project_id())
        })
    else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"No suspended run"}),
            &parts.headers,
        );
    };
    let invalid = || {
        native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid network approval"}),
            &parts.headers,
        )
    };
    let Ok(bytes) = axum::body::to_bytes(body, 65536).await else {
        return invalid();
    };
    let input = match serde_json::from_slice::<Value>(&bytes) {
        Ok(Value::Object(input)) => Value::Object(input),
        Ok(value) => {
            return super::super::agents::root_not_object(
                &value,
                &parts.headers,
            );
        }
        Err(error) => {
            return super::super::agents::malformed_json(
                &bytes,
                &error,
                &parts.headers,
            );
        }
    };
    let approved = match path_decision {
        Some(approved) => approved,
        None => match input["decision"].as_str() {
            Some("approve") => true,
            Some("decline") => false,
            _ => return invalid(),
        },
    };
    if path_decision.is_some() {
        let issues: Vec<Value> = ["runId"]
            .into_iter()
            .filter_map(|field| {
                super::super::agents::string_schema_issue(
                    field,
                    input.get(field),
                )
            })
            .collect();
        if !issues.is_empty() {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body","issues":issues}),
                &parts.headers,
            );
        }
        if input["runId"].as_str().is_some_and(str::is_empty) {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Run id is required"}),
                &parts.headers,
            );
        }
        if !agents::agent_is_registered(&agent) {
            return agents::agent_not_found(&agent, &parts.headers);
        }
    } else if ["runId", "threadId", "resourceId"]
        .iter()
        .any(|key| input[*key].as_str().is_none_or(str::is_empty))
    {
        return invalid();
    }
    match claim(
        &storage.pool,
        &auth.user_id,
        &agent,
        &input,
        approved,
        &tenant,
    )
    .await
    {
        Ok(state) => resume(storage, auth, parts, state).await,
        Err(ClaimError::Database(error)) => super::approval::storage_error(error, &parts.headers),
        Err(ClaimError::Conflict) => native_json(
            StatusCode::CONFLICT,
            json!({"error":"Approval no longer pending"}),
            &parts.headers,
        ),
        Err(ClaimError::ResumeUncertain) => native_json(
            StatusCode::CONFLICT,
            json!({"error":super::approval::RESUME_UNCERTAIN}),
            &parts.headers,
        ),
        Err(ClaimError::Admission(response)) => *response,
        Err(ClaimError::Missing | ClaimError::ForeignThread) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"No suspended run"}),
            &parts.headers,
        ),
    }
}

async fn resume(
    storage: ProjectReads,
    auth: RequestAuth,
    parts: Parts,
    state: super::approval::Cursor,
) -> Response {
    let agent_id = state.agent_id.clone();
    let input = state.input.clone();
    run(storage, auth, parts, agent_id, input, Some(state)).await
}

async fn run(
    storage: ProjectReads,
    auth: RequestAuth,
    parts: Parts,
    agent_id: String,
    input: Value,
    resume: Option<super::approval::Cursor>,
) -> Response {
    let headers = &parts.headers;
    let mut resume_cursor = resume;
    let Some(scope) = parts
        .extensions
        .get::<super::super::contract::ProjectScope>()
        .cloned()
        .map(|scope| {
            scarlett_runtime::pg::memory_api::MemoryScope::new(scope.org_id(), scope.project_id())
        })
    else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Session not found"}),
            headers,
        );
    };
    macro_rules! return_after_recovery {
        ($response:expr) => {{
            if let Some(state) = resume_cursor.as_ref()
                && let Err(error) = restore_claimed_cursor(&storage.pool, state, &scope).await
            {
                tracing::error!(%error, run_id = %state.run_id, "Could not restore claimed network approval");
                return memory_error(headers);
            }
            return $response;
        }};
    }
    if input.get("memory").is_some()
        && input["memory"]["resource"]
            .as_str()
            .is_none_or(str::is_empty)
    {
        return_after_recovery!(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":RESOURCE_REQUIRED}),
            headers,
        ));
    }
    if memory::semantic_recall_requested(&input["memory"]) {
        return_after_recovery!(memory::semantic_recall_error(headers));
    }
    let registered = agents::agent_is_registered(&agent_id);
    if registered && agent_id != "code-agent" {
        return_after_recovery!(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":MEMORY_REQUIRED}),
            headers,
        ));
    }
    let mut input = input;
    let explicit = input["requestContext"]["agentVersionId"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| {
            form_urlencoded::parse(parts.uri.query()?.as_bytes())
                .find_map(|(k, v)| (k == "versionId").then(|| v.into_owned()))
        });
    if let Some(version) = explicit
        && input["versions"]["agents"][&agent_id]["versionId"].is_null()
    {
        input["versions"]["agents"][&agent_id]["versionId"] = Value::String(version);
    }
    if input.get("model").is_some_and(|model| !model.is_string()) {
        return_after_recovery!(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid model override"}),
            headers,
        ));
    }
    let (mut root, stored_model, tool_policy) = if registered {
        let Some(mut root) = agents::rendered_agent("agents", &agent_id) else {
            return_after_recovery!(agents::agent_not_found(&agent_id, headers));
        };
        if agent_id == "code-agent" {
            root["memory"] = json!({});
        }
        use super::super::stored_agents::models::Selections;
        let selected = parts
            .extensions
            .get::<std::sync::Arc<Selections>>()
            .map(AsRef::as_ref);
        let scope = super::super::contract::agent_api::stored_scope::StoredScope::of(&parts.extensions);
        let configured =
            match Selections::generation(selected, scope, &agent_id, &root, false).await {
                Ok(configured) => configured,
                Err(error) => return_after_recovery!(super::selection_unavailable(&error, headers)),
            };
        let model = match input["model"].as_str() {
            Some(requested) if super::valid_model_id(requested) => {
                let provider = configured
                    .as_deref()
                    .and_then(|model| model.split_once('/').map(|(provider, _)| provider))
                    .unwrap_or("openai");
                Some(format!("{provider}/{requested}"))
            }
            Some(requested)
                if requested.split_once('/').is_some_and(|(provider, id)| {
                    !provider.is_empty() && super::valid_model_id(id)
                }) =>
            {
                Some(requested.to_owned())
            }
            Some(_) => {
                return_after_recovery!(native_json(
                    StatusCode::BAD_REQUEST,
                    json!({"error":"Unsupported model override"}),
                    headers,
                ));
            }
            None => configured,
        };
        let Some(model) = model else {
            return_after_recovery!(native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":super::NO_MODEL_ERROR}),
                headers,
            ));
        };
        (root, model, ToolPolicy::Unspecified)
    } else {
        let stored_scope = super::super::contract::agent_api::stored_scope::StoredScope::of(&parts.extensions).cloned().unwrap_or_else(|| super::super::contract::agent_api::stored_scope::StoredScope::new(auth.org_id.clone(), uuid::Uuid::nil(), auth.user_id.clone()));
        let resolved = match stored::resolve(
            &storage.pool,
            &agent_id,
            &auth.user_id,
            stored::Options::new(&input, &parts, "network", &stored_scope),
        )
        .await
        {
            Ok(agent) => agent,
            Err(error) => return_after_recovery!(stored::error_response(error, &agent_id, headers)),
        };
        if resolved.config["memory"].is_null() {
            return_after_recovery!(native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":MEMORY_REQUIRED}),
                headers,
            ));
        }
        let model = input["model"]
            .as_str()
            .map_or(resolved.model, str::to_owned);
        (resolved.config, model, resolved.tool_policy)
    };
    if tool_policy == ToolPolicy::Disabled {
        root["tools"] = Value::Null;
    }
    let Some(task) = message_text(
        input["messages"]
            .as_array()
            .and_then(|messages| messages.iter().rev().find(|m| m["role"] == "user"))
            .unwrap_or(&input["messages"]),
    ) else {
        return_after_recovery!(native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"A user message is required"}),
            headers,
        ));
    };
    let run_id = match super::request_run_id(&input) {
        Ok(id) if !id.is_empty() => id,
        _ => {
            return_after_recovery!(native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"runId is required"}),
                headers,
            ));
        }
    };
    if memory::semantic_recall_requested(&root["memory"])
        || memory::semantic_recall_requested(&input["memory"])
    {
        return_after_recovery!(memory::semantic_recall_error(headers));
    }
    let (thread, resource, _) = memory_ids(&input, &run_id, &auth.user_id);
    let read_only = memory::read_only_requested(&input["memory"], &root["memory"]);
    if super::queue_reserved(&thread) {
        return_after_recovery!(native_json(
            StatusCode::CONFLICT,
            json!({"error":super::RESERVED_QUEUE_THREAD_ERROR}),
            headers,
        ));
    }
    let options = root
        .pointer("/memory/config/options")
        .unwrap_or(&root["memory"]["options"]);
    let history_limit = match &options["lastMessages"] {
        Value::Bool(false) => 0,
        other => other.as_u64().unwrap_or(10).min(50) as usize,
    };
    let write_memory = !read_only;
    let context = match memory::network_context(
        &storage.pool,
        &scope,
        &thread,
        &resource,
        history_limit as i64,
    )
    .await
    {
        Ok(context) => context,
        Err(scarlett_runtime::pg::scarlett_memory::MemoryError::ThreadNotFound(_)) => {
            return_after_recovery!(native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Session not found"}),
                headers,
            ));
        }
        Err(_) => return_after_recovery!(memory_error(headers)),
    };
    let context = context
        .into_iter()
        .filter_map(|message| {
            Some(json!({
                "role":message.get("role")?,
                "content":message_text(&message)?,
            }))
        })
        .collect::<Vec<_>>();
    let limit = input["maxSteps"]
        .as_u64()
        .unwrap_or(MAX_ITERATIONS as u64)
        .clamp(1, MAX_ITERATIONS as u64) as usize;
    let primitives = primitive_catalog(&root);
    let model = stored_model;
    let events = VecDeque::from([
        json!({"type":"start","runId":run_id,"from":"NETWORK","payload":{"id":agent_id}}),
    ]);
    if let Some(state) = resume_cursor.as_ref() {
        let Some(saved) = state.network.as_ref() else {
            return_after_recovery!(memory_error(headers));
        };
        let id = saved.decision["primitiveId"].as_str().unwrap_or_default();
        if state.status != "resuming"
            || state.claim.as_deref().is_none_or(str::is_empty)
            || state.calls.len() != 1
            || state.calls[0]["toolCallId"]
                .as_str()
                .is_none_or(str::is_empty)
            || !state.calls[0]["approved"].is_boolean()
            || state.calls[0]["toolName"] != saved.tool
            || state.calls[0]
                .get("executionResult")
                .is_some_and(|result| !result["ok"].is_boolean())
            || state.agent_id != agent_id
            || state.owner != auth.user_id
            || state.run_id != run_id
            || primitives.get(id).is_none_or(|primitive| {
                primitive["type"] != "tool" || primitive["id"] != saved.tool
            })
        {
            return_after_recovery!(native_json(
                StatusCode::CONFLICT,
                json!({"error":"Network tool is no longer attached"}),
                headers,
            ));
        }
    }
    let journal = super::super::agent_lifecycle_runtime::Journal::open(
        resume_cursor.is_some(),
        &storage.pool,
        &agent_id,
        &run_id,
        &auth.user_id,
        Some((resource.as_str(), thread.as_str())),
        &scope,
        headers,
    )
    .await;
    let journal = match journal {
        Ok(journal) => journal,
        Err(response) => return_after_recovery!(response),
    };
    let resume = match resume_cursor.as_ref() {
        Some(state) => match state.network.as_ref() {
            Some(_) => true,
            None => return_after_recovery!(memory_error(headers)),
        },
        None => false,
    };
    let mut resume_cursor = if resume { resume_cursor.take() } else { None };
    let resume = match resume_cursor.as_ref() {
        Some(state) => match state.network.clone() {
            Some(saved) => Some((state.clone(), saved)),
            None => return memory_error(headers),
        },
        None => None,
    };
    let approval_claim = resume.as_ref().and_then(|(state, _)| state.claim.clone());
    let approval_call_id = resume.as_ref().and_then(|(state, _)| {
        let call = state.calls.first()?;
        if call["approved"] != true || call.get("executionResult").is_some() {
            return None;
        }
        call["toolCallId"].as_str().map(str::to_owned)
    });
    let mut network = Network {
        storage,
        auth,
        scope,
        parts,
        input,
        agent_id,
        root,
        model,
        primitives,
        task,
        thread,
        resource,
        read_only,
        run_id,
        limit,
        results: Vec::new(),
        write_memory,
        journal: None,
        events,
        prefetched: None,
        pending: None,
        approval_claim,
        execution_claim: None,
        approval_call_id,
        execution_unresolved: false,
        pending_cursor: None,
        terminal_memory: None,
        finished: false,
    };
    network.input["history"] = Value::Array(context);
    network.journal = Some(journal);
    if write_memory
        && resume.is_none()
        && let Err(error) = memory::append_network(
            &network.storage.pool,
            &network.scope,
            &network.thread,
            &network.resource,
            "user",
            &network.task,
            true,
        )
        .await
    {
        if let Some(state) = resume_cursor.as_ref()
            && let Err(recovery_error) =
                restore_claimed_cursor(&network.storage.pool, state, &network.scope).await
        {
            tracing::error!(%recovery_error, "Could not restore network approval after memory failure");
            return memory_error(&network.parts.headers);
        }
        if let Some(journal) = network.journal.take() {
            journal.release().await;
        }
        return match error {
            scarlett_runtime::pg::scarlett_memory::MemoryError::ThreadNotFound(_) => native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Session not found"}),
                &network.parts.headers,
            ),
            _ => memory_error(&network.parts.headers),
        };
    }
    let start = if let Some((state, saved)) = resume {
        let id = saved.decision["primitiveId"].as_str().unwrap_or_default();
        let tool_name = state.calls[0]["toolName"].as_str().unwrap_or_default();
        network.results = saved.results;
        let call = &state.calls[0];
        if call["approved"] == true && tool_name == saved.tool {
            if let Some(executed) = call.get("executionResult") {
                if executed["ok"] != true {
                    Err(failure(
                        executed["error"]
                            .as_str()
                            .unwrap_or("Tool execution failed"),
                    ))
                } else {
                    network.approval_call_id = None;
                    network
                        .record(&saved.decision, executed["value"].clone())
                        .await
                }
            } else {
                network.event(
                    "tool-execution-start",
                    json!({"primitiveId":id,"iteration":network.results.len()}),
                );
                network.pending = Some(saved.decision);
                network.advance().await
            }
        } else {
            let reason = call["reason"]
                .as_str()
                .unwrap_or("Tool call was not approved by the user");
            network
                .record(&saved.decision, json!({"error":reason,"approved":false}))
                .await
        }
    } else {
        network.route().await
    };
    if let Err((status, body)) = start {
        network.event("error", body.clone());
        let frame = match persist_events(&mut network, "failed").await {
            Ok(frame) => frame,
            Err(error) => {
                tracing::warn!(%error, "Could not save failed network event");
                return memory_error(&network.parts.headers);
            }
        };
        if network.approval_claim.is_some() {
            return failed_resume_stream(frame, &network.parts.headers);
        }
        return native_json(status, body, &network.parts.headers);
    }
    if network.events.back().is_some_and(|event| {
        event["type"] == "finish" && event["payload"]["finishReason"] == "suspended"
    }) {
        match persist_events(&mut network, "suspended").await {
            Ok(frame) => network.prefetched = Some(frame),
            Err(error) => {
                tracing::warn!(%error, "Could not save suspended network events");
                return memory_error(&network.parts.headers);
            }
        }
    } else if network.finished {
        match persist_events(&mut network, "success").await {
            Ok(frame) => network.prefetched = Some(frame),
            Err(error) => {
                tracing::warn!(%error, "Could not save terminal network events");
                return memory_error(&network.parts.headers);
            }
        }
    }
    let headers = network.parts.headers.clone();
    let stream =
        futures_util::stream::unfold(
            Some(network),
            |state| async move { next_event(state?).await },
        );
    let mut response = native_raw_json(StatusCode::OK, Body::from_stream(stream), &headers);
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
}
#[path = "network/persistence.rs"]
mod persistence;
#[path = "network/routing.rs"]
mod routing;
use persistence::{Failure, failed_resume_stream, failure, memory_error, next_event, persist_events, restore_claimed_cursor};
use routing::{memory_ids, message_text, parse_decision, primitive_catalog, routing_prompt};
pub(in crate::units) use routing::DelegationStart;
impl Network {
    fn event(&mut self, kind: &str, payload: Value) {
        self.events
            .push_back(json!({"type":kind,"runId":self.run_id,"from":"NETWORK","payload":payload}));
    }
    async fn route(&mut self) -> Result<(), Failure> {
        let iteration = self.results.len();
        let mut prompt = routing_prompt(
            &self.root,
            &self.primitives,
            &self.task,
            &self.results,
            iteration + 1 == self.limit,
        );
        if let Some(history) = self.input.get("history") {
            prompt.push_str(&format!("\nConversation history: {history}"));
        }
        if prompt.len() > 4 * 1024 * 1024 {
            return Err(failure("Network context exceeds the model request limit"));
        }
        let input = json!({"messages":prompt,"maxSteps":1});
        let job = queue::Generation {
            storage: self.storage.clone(),
            browser: None,
            browser_scope: None,
            auth: self.auth.clone(),
            scope: self.scope.clone(),
            judge: self.parts.extensions.get().cloned().unwrap_or_default(),
            #[cfg(test)]
            endpoint_override: self.parts.extensions.get().cloned().map(Extension),
            headers: self.parts.headers.clone(),
            agent_id: format!("{}:routing", self.agent_id),
            agent: json!({"name":self.root["name"],"instructions":"Return a single network routing decision JSON object with no surrounding text."}),
            stored_model: Some(self.model.clone()),
            tool_policy: ToolPolicy::Disabled,
            input,
            run_id: format!("{}:routing:{iteration}", self.run_id),
            is_stream: false,
            resume: None,
            funding_scope: self.parts.extensions.get().cloned(),
            stop_when: None,
            on_suspended: None,
        };
        let (status, body) = invoke::response_json(super::execute(job, None, None).await)
            .await
            .map_err(failure)?;
        if !status.is_success() {
            return Err((status, body));
        }
        let decision = body["text"]
            .as_str()
            .and_then(parse_decision)
            .ok_or_else(|| failure("Routing model returned invalid network decision JSON"))?;
        let id = decision["primitiveId"].as_str().unwrap_or_default();
        let kind = decision["primitiveType"].as_str().unwrap_or_default();
        let done = id == "none" && kind == "none";
        if !done {
            let Some(primitive) = self.primitives.get(id) else {
                return Err((
                    StatusCode::BAD_REQUEST,
                    json!({"error":format!("Primitive {id} is not attached to agent {}",self.agent_id)}),
                ));
            };
            if primitive["type"] != kind {
                return Err((
                    StatusCode::BAD_REQUEST,
                    json!({"error":format!("Primitive {id} has the wrong type")}),
                ));
            }
        }
        self.event("routing-agent-end",json!({"task":self.task,"primitiveId":id,"primitiveType":kind,"prompt":decision["prompt"],"selectionReason":decision["selectionReason"],"iteration":iteration}));
        if done {
            return self
                .finish(decision["selectionReason"].as_str().unwrap_or_default())
                .await;
        }
        if kind == "tool" {
            let tool = self.primitives[id]["id"]
                .as_str()
                .ok_or_else(|| failure("Invalid network tool"))?;
            if self.input["requireToolApproval"] == true
                || super::approval::needs_approval(&self.root, tool)
            {
                return self.suspend(tool.to_owned(), decision).await;
            }
        }
        self.event(
            &format!("{kind}-execution-start"),
            json!({"primitiveId":id,"primitiveType":kind,"prompt":decision["prompt"],"iteration":iteration}),
        );
        self.pending = Some(decision);
        Ok(())
    }
    async fn suspend(&mut self, tool: String, decision: Value) -> Result<(), Failure> {
        let args: Value = serde_json::from_str(decision["prompt"].as_str().unwrap_or_default())
            .map_err(failure)?;
        let call = json!({"toolCallId":uuid::Uuid::new_v4().to_string(),"toolName":tool,"args":args,"requiresApproval":true});
        let mut input = json!({"runId":self.run_id,"model":self.model,"memory":{"thread":self.thread,"resource":self.resource,"readOnly":self.read_only}});
        if let Some(context) = self.input.get("requestContext") {
            input["requestContext"] = super::preparation::snapshot_context(Some(context));
        }
        for key in ["messages", "maxSteps", "versions", "requireToolApproval"] {
            if let Some(value) = self.input.get(key) {
                input[key] = value.clone();
            }
        }
        let state = super::approval::Cursor {
            owner: self.auth.user_id.clone(),
            agent_id: self.agent_id.clone(),
            run_id: self.run_id.clone(),
            input,
            stream: true,
            round: self.results.len() + 1,
            wire: Value::Null,
            response: Value::Null,
            calls: vec![call.clone()],
            text: String::new(),
            positions: Vec::new(),
            protected: Vec::new(),
            status: "suspended".into(),
            claim: None,
            network: Some(PendingTool {
                decision,
                results: std::mem::take(&mut self.results),
                tool,
            }),
            completed_steps: Vec::new(),
            funding_round: None,
            delivered: Vec::new(),
        };
        self.pending_cursor = Some(state);
        self.event("tool-call-approval", call);
        self.event("finish", json!({"finishReason":"suspended"}));
        self.finished = true;
        Ok(())
    }
    async fn advance(&mut self) -> Result<(), Failure> {
        let Some(decision) = self.pending.take() else {
            return self.route().await;
        };
        let id = decision["primitiveId"].as_str().unwrap_or_default();
        let primitive = &self.primitives[id];
        let prompt = decision["prompt"].as_str().unwrap_or_default();
        let call_id = self.approval_call_id.clone();
        if self.execution_claim.is_none()
            && let Some(claim) = self.approval_claim.as_deref()
        {
            self.execution_claim = Some(
                super::approval::mark_execution_started(
                    &self.storage.pool,
                    &self.run_id,
                    claim,
                    &self.scope,
                )
                .await
                .map_err(|error| failure(error.to_string()))?,
            );
        } else if let Some(claim) = self.execution_claim.as_deref() {
            super::approval::renew_execution(&self.storage.pool, &self.run_id, claim, &self.scope)
                .await
                .map_err(|_| failure(super::approval::RESUME_UNCERTAIN))?;
        }
        self.execution_unresolved = self.execution_claim.is_some() && call_id.is_some();
        let result = self.dispatch(primitive, prompt).await;
        if let (Some(claim), Some(call_id)) = (self.execution_claim.as_deref(), call_id.as_deref())
        {
            let saved = result.clone().map_err(|error| {
                error.1["error"]
                    .as_str()
                    .unwrap_or("Tool execution failed")
                    .to_owned()
            });
            super::approval::persist_network_executed(
                &self.storage.pool,
                &self.run_id,
                claim,
                call_id,
                primitive["id"].as_str().unwrap_or_default(),
                &saved,
                &self.scope,
            )
            .await
            .map_err(|_| failure(super::approval::RESUME_UNCERTAIN))?;
            self.execution_unresolved = false;
            self.approval_call_id = None;
        } else {
            self.execution_unresolved = false;
        }
        let result = match result {
            Err((status, _)) if primitive["type"] == "agent" => {
                json!({"error":format!("Delegated agent failed (HTTP {})", status.as_u16())})
            }
            other => other?,
        };
        self.record(&decision, result).await
    }
    async fn record(&mut self, decision: &Value, result: Value) -> Result<(), Failure> {
        let id = decision["primitiveId"].as_str().unwrap_or_default();
        let kind = decision["primitiveType"].as_str().unwrap_or_default();
        let prompt = decision["prompt"].as_str().unwrap_or_default();
        let text = result
            .get("text")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| result.to_string());
        let iteration = self.results.len();
        self.event(
            &format!("{kind}-execution-end"),
            json!({"primitiveId":id,"result":text,"iteration":iteration}),
        );
        self.results.push(json!({"primitiveId":id,"primitiveType":kind,"selectionReason":decision["selectionReason"],"input":prompt,"result":result}));
        if self.results.len() == self.limit {
            self.finish(&text).await?;
        }
        Ok(())
    }
    async fn dispatch(&self, primitive: &Value, prompt: &str) -> Result<Value, Failure> {
        let Some(scope) =
            super::super::contract::agent_api::stored_scope::StoredScope::of(&self.parts.extensions)
                .cloned()
        else {
            return Err(failure("Project scope required"));
        };
        let services = dynamic::Services {
            storage: &self.storage,
            extensions: &self.parts.extensions,
            headers: &self.parts.headers,
        };
        let id = primitive["id"]
            .as_str()
            .ok_or_else(|| failure("Missing primitive id"))?;
        match primitive["type"].as_str() {
            Some("agent") => {
                let mut body = json!({"messages":prompt,"runId":format!("{}:{}:{id}",self.run_id,self.results.len())});
                if let Some(context) = self.input.get("requestContext") {
                    body["requestContext"] = context.clone();
                }
                routing::apply_delegation_hook(&self.parts.extensions, id, &mut body).map_err(failure)?;
                if let Some(version) = self.input["versions"]["agents"].get(id) {
                    body["versions"]["agents"][id] = version.clone();
                }
                if let Some(status) = self.input["versions"].get("defaultStatus") {
                    body["versions"]["defaultStatus"] = status.clone();
                }
                body["memory"] = routing::delegated_memory(&self.run_id, self.results.len(), &self.resource, id, self.read_only);
                if id == "code-agent" {
                    body["model"] = json!(self.model);
                    body["activeTools"] = json!([]);
                }
                let encoded: String = url::form_urlencoded::byte_serialize(id.as_bytes())
                    .collect::<String>()
                    .replace('+', "%20");
                let mut request = invoke::request_with_body(
                    Method::POST,
                    &format!("/api/agents/{encoded}/stream"),
                    body,
                    services.headers,
                )
                .map_err(failure)?;
                *request.extensions_mut() = services.extensions.clone();
                let response = super::handle(
                    Extension(self.storage.clone()),
                    services.extensions.get().cloned().map(Extension),
                    request,
                )
                .await;
                if !response.status().is_success() {
                    let (status, value) = invoke::response_json(response).await.map_err(failure)?;
                    return Err((status, value));
                }
                let bytes = axum::body::to_bytes(response.into_body(), 4_194_304)
                    .await
                    .map_err(failure)?;
                let text = routing::streamed_text(&bytes).map_err(failure)?;
                Ok(json!({"text":text}))
            }
            Some("tool") => {
                let args = serde_json::from_str(prompt).map_err(failure)?;
                invoke::invoke_tool(&services, id, args, self.input.get("requestContext"))
                    .await
                    .map_err(failure)
            }
            Some("workflow") => {
                let args: Value = serde_json::from_str(prompt).map_err(failure)?;
                let mut body = json!({"inputData":args});
                if let Some(context) = self.input.get("requestContext") {
                    body["requestContext"] = context.clone();
                }
                match dynamic::run_new(&services, &scope, id, &body).await {
                    Ok(value) => Ok(value),
                    Err(response) => Err(invoke::response_json(response).await.map_err(failure)?),
                }
            }
            _ => Err(failure("Unknown network primitive")),
        }
    }
}
