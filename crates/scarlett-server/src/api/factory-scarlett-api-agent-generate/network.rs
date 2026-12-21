use super::{ProjectReads, ToolPolicy, queue, stored, stream};
use crate::units::{
    factory_health, factory_scarlett_api_agents as agents,
    factory_scarlett_api_workflows::dynamic,
    factory_request_auth::{RequestAuth, resolve_request_auth},
    factory_request_gate, factory_workflow_dynamic_invoke as invoke, native_json, native_raw_json,
};
use axum::{
    body::Body,
    extract::{Extension, Path, Request},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header, request::Parts},
    response::Response,
};
use scarlett_runtime::pg::scarlett_memory::{self, NewMessage};
use serde_json::{Value, json};
use std::{collections::VecDeque, convert::Infallible, future::Future};
const MEMORY_REQUIRED: &str = "Memory is required for the agent network to function properly. Please configure memory for the agent.";
const RESOURCE_REQUIRED: &str = "A resource ID is required when using memory. Provide memory.resource in the request body, or configure server auth with mapUserToResourceId to derive it from the authenticated user.";
const MAX_ITERATIONS: usize = 10;

#[derive(serde::Serialize, serde::Deserialize)]
pub(in crate::units) struct PendingTool {
    decision: Value,
    results: Vec<Value>,
    tool: String,
}

struct Network {
    storage: ProjectReads,
    auth: RequestAuth,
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
    events: VecDeque<Value>,
    pending: Option<Value>,
    approval_claim: Option<String>,
    finished: bool,
}

pub(in crate::units) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    Path(agent_id): Path<String>,
    request: Request,
) -> Response {
    if request.method() == Method::OPTIONS {
        return factory_health::options(request.headers());
    }
    if request.method() != Method::POST {
        return factory_request_gate::not_found(&request);
    }
    let Ok(auth) = resolve_request_auth(&request) else {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    };
    let (request, input) = match agents::validate_agent_execution_body(request).await {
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
    use super::approval::{claim, ClaimError};
    let Ok(auth) = resolve_request_auth(&request) else {
        return native_json(StatusCode::UNAUTHORIZED, json!({"error":"unauthorized"}), request.headers());
    };
    let (parts, body) = request.into_parts();
    let invalid = || native_json(StatusCode::BAD_REQUEST, json!({"error":"Invalid network approval"}), &parts.headers);
    let Ok(bytes) = axum::body::to_bytes(body, 65536).await else { return invalid() };
    let Ok(input) = serde_json::from_slice::<Value>(&bytes) else { return invalid() };
    let approved = match input["decision"].as_str() {
        Some("approve") => true,
        Some("decline") => false,
        _ => return invalid(),
    };
    if ["runId","threadId","resourceId"].iter().any(|key| input[*key].as_str().is_none_or(str::is_empty)) {
        return invalid();
    }
    match claim(&storage.pool, &auth.user_id, &agent, &input, approved).await {
        Ok(state) => resume(storage, auth, parts, state).await,
        Err(ClaimError::Database(error)) => super::approval::storage_error(error, &parts.headers),
        Err(ClaimError::Conflict) => native_json(StatusCode::CONFLICT, json!({"error":"Approval no longer pending"}), &parts.headers),
        Err(_) => native_json(StatusCode::NOT_FOUND, json!({"error":"No suspended run"}), &parts.headers),
    }
}

async fn resume(
    storage: ProjectReads,
    auth: RequestAuth,
    parts: Parts,
    mut state: super::approval::Cursor,
) -> Response {
    let agent_id = std::mem::take(&mut state.agent_id);
    let input = state.input.take();
    run(
        storage,
        auth,
        parts,
        agent_id,
        input,
        Some(state),
    )
    .await
}

async fn run(
    storage: ProjectReads,
    auth: RequestAuth,
    parts: Parts,
    agent_id: String,
    mut input: Value,
    resume: Option<super::approval::Cursor>,
) -> Response {
    let headers = &parts.headers;
    if input.get("memory").is_some()
        && input["memory"]["resource"]
            .as_str()
            .is_none_or(str::is_empty)
    {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":RESOURCE_REQUIRED}),
            headers,
        );
    }
    if agents::agent_memory_resolution_threw(&agent_id) {
        return memory_error(headers);
    }
    if agents::agent_is_registered(&agent_id) {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":MEMORY_REQUIRED}),
            headers,
        );
    }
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
    let resolved = match stored::resolve(
        &storage.pool,
        &agent_id,
        &auth.user_id,
        stored::Options::new(&input, &parts, "network"),
    )
    .await
    {
        Ok(agent) => agent,
        Err(error) => return stored::error_response(error, &agent_id, headers),
    };
    let mut root = resolved.config;
    if root["memory"].is_null() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":MEMORY_REQUIRED}),
            headers,
        );
    }
    if resolved.tool_policy == ToolPolicy::Disabled {
        root["tools"] = Value::Null;
    }
    let Some(task) = message_text(
        input["messages"]
            .as_array()
            .and_then(|messages| messages.iter().rev().find(|m| m["role"] == "user"))
            .unwrap_or(&input["messages"]),
    ) else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"A user message is required"}),
            headers,
        );
    };
    let run_id = match super::request_run_id(&input) {
        Ok(id) if !id.is_empty() => id,
        _ => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"runId is required"}),
                headers,
            );
        }
    };
    let (thread, resource, read_only) = memory_ids(&input, &agent_id, &run_id);
    if super::queue_reserved(&thread) {
        return native_json(
            StatusCode::CONFLICT,
            json!({"error":super::RESERVED_QUEUE_THREAD_ERROR}),
            headers,
        );
    }
    let options = root
        .pointer("/memory/config/options")
        .unwrap_or(&root["memory"]["options"]);
    let history_limit = match &options["lastMessages"] {
        Value::Bool(false) => 0,
        other => other.as_u64().unwrap_or(10).min(50) as i64,
    };
    let mut context = Vec::new();
    if history_limit > 0 {
        let Ok(history) = scarlett_memory::list_messages(
            &storage.pool,
            &thread,
            &resource,
            0,
            history_limit,
            scarlett_memory::Order::Desc,
        )
        .await
        else {
            return memory_error(headers);
        };
        for message in history.iter().rev() {
            if let Some(text) = message_text(message) {
                context.push(json!({"role":message["role"],"content":text}));
            }
        }
    }
    if !read_only {
        match scarlett_memory::ensure_thread(&storage.pool, &thread, &resource).await {
            Ok(true) => {}
            Ok(false) => {
                return native_json(
                    StatusCode::NOT_FOUND,
                    json!({"error":"Session not found"}),
                    headers,
                );
            }
            Err(_) => return memory_error(headers),
        }
    }
    let limit = input["maxSteps"]
        .as_u64()
        .unwrap_or(MAX_ITERATIONS as u64)
        .clamp(1, MAX_ITERATIONS as u64) as usize;
    let primitives = primitive_catalog(&root);
    let model = input["model"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or(resolved.model);
    let events = VecDeque::from([
        json!({"type":"start","runId":run_id,"from":"NETWORK","payload":{"id":agent_id}}),
    ]);
    let approval_claim = resume.as_ref().and_then(|state| state.claim.clone());
    let mut network = Network {
        storage,
        auth,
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
        events,
        pending: None,
        approval_claim,
        finished: false,
    };
    network.input["history"] = Value::Array(context);
    let start = if let Some(state) = resume {
        let Some(saved) = state.network else {
            return memory_error(&network.parts.headers);
        };
        let id = saved.decision["primitiveId"].as_str().unwrap_or_default();
        if network
            .primitives
            .get(id)
            .is_none_or(|p| p["type"] != "tool" || p["id"] != saved.tool)
        {
            return native_json(
                StatusCode::CONFLICT,
                json!({"error":"Network tool is no longer attached"}),
                &network.parts.headers,
            );
        }
        network.results = saved.results;
        let call = &state.calls[0];
        if call["approved"] == true {
            network.event(
                "tool-execution-start",
                json!({"primitiveId":id,"iteration":network.results.len()}),
            );
            network.pending = Some(saved.decision);
            network.advance().await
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
        if network.approval_claim.is_some() {
            return failed_resume_stream(&network.run_id, body, &network.parts.headers);
        }
        return native_json(status, body, &network.parts.headers);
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
fn next_event(
    mut network: Network,
) -> impl Future<Output = Option<(Result<String, Infallible>, Option<Network>)>> + Send {
    async move {
        if network.events.is_empty()
            && !network.finished
            && let Err((_, error)) = network.advance().await
        {
            network.finished = true;
            network.event("error", error);
        }
        match network.events.pop_front() {
            Some(event) => Some((Ok(format!("data: {event}\n\n")), Some(network))),
            None => Some((Ok("data: [DONE]\n\n".to_owned()), None)),
        }
    }
}
fn failed_resume_stream(run_id: &str, error: Value, headers: &HeaderMap) -> Response {
    let mut body = String::new();
    stream::event(
        &mut body,
        json!({"type":"error","runId":run_id,"from":"NETWORK","payload":error}),
    );
    body.push_str("data: [DONE]\n\n");
    let mut response = native_raw_json(StatusCode::OK, Body::from(body), headers);
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    response
}

fn memory_error(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"Agent memory could not be resolved"}),
        headers,
    )
}
type Failure = (StatusCode, Value);
fn failure(error: impl std::fmt::Display) -> Failure {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":error.to_string()}),
    )
}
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
        let job = queue::Generation {
            storage: self.storage.clone(),
            browser: None,
            auth: self.auth.clone(),
            judge: self.parts.extensions.get().cloned().unwrap_or_default(),
            #[cfg(test)]
            endpoint_override: self.parts.extensions.get().cloned().map(Extension),
            headers: self.parts.headers.clone(),
            agent_id: self.agent_id.clone(),
            agent: json!({"name":self.root["name"],"instructions":self.root["instructions"]}),
            stored_model: Some(self.model.clone()),
            tool_policy: ToolPolicy::Disabled,
            input: json!({"messages":prompt,"maxSteps":1}),
            run_id: format!("{}:routing:{iteration}", self.run_id),
            is_stream: false,
            resume: None,
        };
        let (status, body) = invoke::response_json(super::execute(job, None).await)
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
            json!({"primitiveId":id,"iteration":iteration}),
        );
        self.pending = Some(decision);
        Ok(())
    }
    async fn suspend(&mut self, tool: String, decision: Value) -> Result<(), Failure> {
        let args: Value = serde_json::from_str(decision["prompt"].as_str().unwrap_or_default())
            .map_err(failure)?;
        let call = json!({"toolCallId":uuid::Uuid::new_v4().to_string(),"toolName":tool,"args":args,"requiresApproval":true});
        let mut input = json!({"runId":self.run_id,"model":self.model,"memory":{"thread":self.thread,"resource":self.resource,"readOnly":self.read_only}});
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
        };
        state
            .persist(&self.storage.pool, None)
            .await
            .map_err(|error| {
                tracing::warn!(%error,"Network approval persistence failed");
                failure("Could not suspend tool")
            })?;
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
        let result = self.dispatch(primitive, prompt).await?;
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
                if let Some(version) = self.input["versions"]["agents"].get(id) {
                    body["versions"]["agents"][id] = version.clone();
                }
                if let Some(status) = self.input["versions"].get("defaultStatus") {
                    body["versions"]["defaultStatus"] = status.clone();
                }
                if id == "code-agent" {
                    body["memory"] = json!({"thread":format!("{}:{}:{id}",self.run_id,self.results.len()),"resource":self.resource});
                    body["model"] = json!(self.model);
                    body["activeTools"] = json!([]);
                }
                let encoded: String = url::form_urlencoded::byte_serialize(id.as_bytes())
                    .collect::<String>()
                    .replace('+', "%20");
                let mut request = invoke::request_with_body(
                    Method::POST,
                    &format!("/api/agents/{encoded}/generate"),
                    body,
                    services.headers,
                )
                .map_err(failure)?;
                *request.extensions_mut() = services.extensions.clone();
                let response = super::handle(
                    Extension(self.storage.clone()),
                    services.extensions.get().cloned().map(Extension),
                    #[cfg(test)]
                    services.extensions.get().cloned().map(Extension),
                    request,
                )
                .await;
                let (status, value) = invoke::response_json(response).await.map_err(failure)?;
                if !status.is_success() {
                    return Err((status, value));
                }
                let text = value["text"]
                    .as_str()
                    .ok_or_else(|| failure("Agent returned no text"))?;
                Ok(json!({"text":text}))
            }
            Some("tool") => {
                let args = serde_json::from_str(prompt).map_err(failure)?;
                invoke::invoke_tool(
                    &self.storage,
                    id,
                    &args,
                    services.headers,
                )
                .await
                .map_err(failure)
            }
            Some("workflow") => {
                let args: Value = serde_json::from_str(prompt).map_err(failure)?;
                let mut body = json!({"inputData":args});
                if let Some(context) = self.input.get("requestContext") {
                    body["requestContext"] = context.clone();
                }
                match dynamic::run_new(&services, id, &body).await {
                    Ok(value) => Ok(value),
                    Err(response) => Err(invoke::response_json(response).await.map_err(failure)?),
                }
            }
            _ => Err(failure("Unknown network primitive")),
        }
    }
    async fn finish(&mut self, text: &str) -> Result<(), Failure> {
        if !self.read_only {
            let rows = [("user", &*self.task), ("assistant", text)].map(|(role, text)| {
                (
                    role,
                    uuid::Uuid::new_v4().to_string(),
                    json!({"format":2,"parts":[{"type":"text","text":text}]}).to_string(),
                )
            });
            let messages = rows.each_ref().map(|(role, id, content)| NewMessage {
                id,
                thread_id: &self.thread,
                resource_id: &self.resource,
                role,
                content,
                created_at: None,
            });
            scarlett_memory::append_turn(&self.storage.pool, &messages, None)
                .await
                .map_err(|_| failure("Agent memory could not be saved"))?;
        }
        if let Some(token) = self.approval_claim.as_deref() {
            super::approval::release(&self.storage.pool, &self.run_id, token)
                .await
                .map_err(|error| {
                    failure(format!("Could not complete network approval: {error}"))
                })?;
            self.approval_claim = None;
        }
        self.finished = true;
        let results = std::mem::take(&mut self.results);
        self.event("finish", json!({"text":text,"steps":results}));
        Ok(())
    }
}
fn primitive_catalog(root: &Value) -> serde_json::Map<String, Value> {
    let mut primitives = serde_json::Map::new();
    for (name, child) in root
        .get("agents")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let id = child.get("id").and_then(Value::as_str).unwrap_or(name);
        let description = child.get("name").and_then(Value::as_str).unwrap_or(id);
        primitives.insert(
            name.clone(),
            json!({"type":"agent","id":id,"description":description}),
        );
    }
    for (name, workflow) in root
        .get("workflows")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let id = workflow.get("id").and_then(Value::as_str).unwrap_or(name);
        let description = workflow
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or(name);
        primitives.insert(
            name.clone(),
            json!({"type":"workflow","id":id,"description":description}),
        );
    }
    for (name, tool) in root
        .get("tools")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let id = tool.get("id").and_then(Value::as_str).unwrap_or(name);
        let description = tool
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or(id);
        primitives.insert(
            name.clone(),
            json!({"type":"tool","id":id,"description":description}),
        );
    }
    primitives
}

fn routing_prompt(
    root: &Value,
    primitives: &serde_json::Map<String, Value>,
    task: &str,
    results: &[Value],
    last_iteration: bool,
) -> String {
    let rows = primitives
        .iter()
        .map(|(id, primitive)| {
            format!(
                "- {id} ({}): {}",
                primitive["type"].as_str().unwrap_or("unknown"),
                primitive["description"].as_str().unwrap_or("")
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "You are an agent-network router. Choose one attached primitive to make progress on the user's task. You may only select ids from the attached primitive list; never invent a primitive. If the task is complete, or no primitive is appropriate, return primitiveId and primitiveType as \"none\" and explain the final answer in selectionReason. Return only one JSON object with string fields primitiveId, primitiveType, prompt, selectionReason. For agents, prompt is plain text. For tools and workflows, prompt is a JSON string matching their input.\nAgent: {}\nAgent instructions: {}\nAttached primitives:\n{}\nUser task: {}\nPrevious primitive results: {}\n{}",
        root["name"].as_str().unwrap_or("Agent"),
        root["instructions"].as_str().unwrap_or(""),
        if rows.is_empty() { "(none)" } else { &rows },
        task,
        serde_json::to_string(results).unwrap_or_default(),
        if last_iteration {
            "This is the final allowed iteration. Either select one primitive and its result becomes the final response, or finish now."
        } else {
            ""
        }
    )
}

fn parse_decision(text: &str) -> Option<Value> {
    let decision: Value = serde_json::from_str(text.trim()).ok()?;
    let object = decision.as_object()?;
    ["primitiveId", "primitiveType", "prompt", "selectionReason"]
        .iter()
        .all(|field| object.get(*field).is_some_and(Value::is_string))
        .then_some(decision)
}

fn memory_ids(input: &Value, agent_id: &str, run_id: &str) -> (String, String, bool) {
    let memory = &input["memory"];
    let thread = memory
        .get("thread")
        .and_then(|value| {
            value
                .as_str()
                .or_else(|| value.get("id").and_then(Value::as_str))
        })
        .filter(|value| !value.is_empty())
        .unwrap_or(run_id)
        .to_owned();
    let resource = memory
        .get("resource")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or(agent_id)
        .to_owned();
    (
        thread,
        resource,
        memory["readOnly"].as_bool().unwrap_or(false),
    )
}

fn message_text(message: &Value) -> Option<String> {
    if let Some(text) = message.as_str() {
        return Some(text.to_owned());
    }
    let content = message.get("content")?;
    match content.get("parts").unwrap_or(content) {
        Value::String(text) => Some(text.clone()),
        Value::Array(parts) => Some(
            parts
                .iter()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        _ => None,
    }
}
