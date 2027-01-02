#![forbid(unsafe_code)]

use axum::Router;
use axum::body::{HttpBody, to_bytes};
use axum::extract::{Extension, Request};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, post};

use serde_json::{Value, json};
use std::future::Future;
use std::pin::Pin;

use scarlett_core::contracts::v8_json_diagnostic::json_parse_error;

use super::browser;
use super::factory_agent_knowledge_context;
use super::factory_knowledge_binding;
use super::factory_agent_lifecycle_runtime::{Claim, Journal};
use super::factory_request_auth::resolve_request_auth;
use super::factory_scarlett_api_agents::{BuilderResolver, BuilderStore};
use super::factory_scarlett_api_stored_agents::tool_policy::ToolPolicy;
use super::{ProjectReads, native_json, native_raw_json};
use scarlett_runtime::knowledge_context::KnowledgeExecutionContext;
use scarlett_runtime::pg::memory_api::MemoryScope;

#[path = "factory-scarlett-api-agent-generate/approval.rs"]
pub(super) mod approval;
#[path = "factory-scarlett-api-agent-generate/attachment.rs"]
mod attachment;
#[path = "factory-scarlett-api-agent-generate/code_agent.rs"]
mod code_agent;
#[path = "factory-scarlett-api-agent-generate/completion.rs"]
mod completion;
#[path = "factory-scarlett-api-agent-generate/enhance.rs"]
pub(super) mod enhance;
#[path = "factory-scarlett-api-agent-generate/idle.rs"]
mod idle;
#[path = "factory-scarlett-api-agent-generate/memory.rs"]
mod memory;
#[path = "factory-scarlett-api-agent-generate/observer_commit.rs"]
mod observer_commit;
#[path = "factory-scarlett-api-agent-generate/observer_provider.rs"]
mod observer_provider;
#[path = "factory-scarlett-api-agent-generate/text_completion.rs"]
mod text_completion;
pub(super) use memory::notification;
pub(super) use stored::visible;

pub(super) fn empty_container(value: &Value) -> bool {
    value.as_object().is_some_and(|fields| fields.is_empty())
        || value.as_array().is_some_and(|values| values.is_empty())
}

pub(super) fn valid_model_id(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= 256
        && model
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.:".contains(&byte))
}

pub(super) fn plain_memory(value: &Value) -> bool {
    let Some(fields) = value.as_object() else {
        return false;
    };
    let fields = match fields.get("type").and_then(Value::as_str) {
        Some("inline") if fields.len() == 2 => {
            match fields.get("config").and_then(Value::as_object) {
                Some(fields) => fields,
                None => return false,
            }
        }
        None => fields,
        _ => return false,
    };
    fields.iter().all(|(key, value)| match key.as_str() {
        "options" => value.as_object().is_some_and(|options| {
            options.iter().all(|(key, value)| match key.as_str() {
                "readOnly" => value.is_boolean(),
                "generateTitle" => value.as_bool() == Some(false),
                "semanticRecall" => value.as_bool().is_some() || value.as_object().is_some(),
                "lastMessages" => value.as_bool() == Some(false) || value.as_u64().is_some(),
                _ => false,
            })
        }),
        "vector" | "observationalMemory" => value.as_bool() == Some(false),
        _ => false,
    })
}
#[path = "factory-scarlett-api-agent-generate/openai.rs"]
mod openai;
#[path = "factory-scarlett-api-agent-generate/openai_diagnostic.rs"]
mod openai_diagnostic;
use scarlett_runtime::turn::provider_endpoint as provider;
#[path = "factory-scarlett-api-agent-generate/follow_up.rs"]
mod follow_up;
#[path = "factory-scarlett-api-agent-generate/network.rs"]
pub(super) mod network;
#[path = "factory-scarlett-api-agent-generate/queue.rs"]
mod queue;
pub(crate) use queue::run_queue_recovery;
#[cfg(test)]
pub(in crate::units) use queue::{
    expire as expire_agent_queue, recover_due as recover_agent_queue_due,
    status as agent_queue_status,
};
#[path = "factory-scarlett-api-agent-generate/request.rs"]
mod request;
#[path = "factory-scarlett-api-agent-generate/route.rs"]
mod route;
#[path = "factory-scarlett-api-agent-generate/scoring.rs"]
pub(super) mod scoring;
#[path = "factory-scarlett-api-agent-generate/stored.rs"]
mod stored;
#[path = "factory-scarlett-api-agent-generate/stream.rs"]
mod stream;
#[path = "factory-scarlett-api-agent-generate/stream_events.rs"]
mod stream_events;
#[path = "factory-scarlett-api-agent-generate/task_events.rs"]
mod task_events;
#[path = "factory-scarlett-api-agent-generate/task_wire.rs"]
mod task_wire;
#[path = "factory-scarlett-api-agent-generate/tokenx.rs"]
mod tokenx;
#[path = "factory-scarlett-api-agent-generate/usage.rs"]
mod usage;

use code_agent::code_agent_stream_error;
use completion::invalid_request;
use memory::Memory;
use openai::output_text;
use request::{Turns, active_tool_definitions, parse_turns, provider_request};
use scarlett_runtime::turn::provider::WireRequest;
use scarlett_runtime::turn::responses_tool_loop;
use scarlett_runtime::turn::responses_tool_projection::{Context, project};
use scarlett_runtime::turn::rig_boundary::ChatProvider;
use scarlett_runtime::turn::rig_http::RigHttp;
use scarlett_runtime::turn::turn_wire::WireKind;
use usage::js_numbers;

#[path = "factory-scarlett-api-agent-generate/call_funding.rs"]
pub(in crate::units) mod call_funding;
#[path = "factory-scarlett-api-agent-generate/response_text.rs"]
mod response_text;
pub(super) use response_text::{TextFormat, execute as execute_response_text};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AgentProvider {
    Native(WireKind),
    Chat(ChatProvider),
}

impl From<WireKind> for AgentProvider {
    fn from(kind: WireKind) -> Self {
        Self::Native(kind)
    }
}

impl AgentProvider {
    fn name(self) -> &'static str {
        match self {
            Self::Native(WireKind::OpenAi) => "openai",
            Self::Native(WireKind::Anthropic) => "anthropic",
            Self::Chat(chat) => chat.name(),
        }
    }
}

const BODY_LIMIT: usize = 4_718_592;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::units) struct RouteMetadata {
    pub(in crate::units) method: &'static str,
    pub(in crate::units) path: &'static str,
}

pub(in crate::units) const ROUTES: &[RouteMetadata] = &[
    RouteMetadata {
        method: "POST",
        path: "/api/agents/{agent_id}/generate",
    },
    RouteMetadata {
        method: "POST",
        path: "/api/agents/{agent_id}/stream",
    },
    RouteMetadata {
        method: "POST",
        path: "/api/agents/{agent_id}/observe",
    },
    RouteMetadata {
        method: "POST",
        path: "/api/agents/{agent_id}/recover",
    },
    RouteMetadata {
        method: "POST",
        path: "/api/agents/{agent_id}/approve-tool-call",
    },
    RouteMetadata {
        method: "POST",
        path: "/api/agents/{agent_id}/decline-tool-call",
    },
    RouteMetadata {
        method: "POST",
        path: "/api/agents/{agent_id}/approve-tool-call-generate",
    },
    RouteMetadata {
        method: "POST",
        path: "/api/agents/{agent_id}/decline-tool-call-generate",
    },
    RouteMetadata {
        method: "POST",
        path: "/api/agents/{agent_id}/network",
    },
];

pub(in crate::units) fn registration() -> Router<super::Original> {
    Router::new()
        .route("/api/agents/{agent_id}/generate", any(handle))
        .route("/api/agents/{agent_id}/stream", any(handle))
        .route(
            "/api/agents/{agent_id}/observe",
            post(super::factory_agent_lifecycle_routes::handle),
        )
        .route(
            "/api/agents/{agent_id}/recover",
            post(super::factory_agent_lifecycle_routes::handle),
        )
        .route(
            "/api/agents/{agent_id}/approve-tool-call",
            post(approval::decide_native),
        )
        .route(
            "/api/agents/{agent_id}/decline-tool-call",
            post(approval::decide_native),
        )
        .route(
            "/api/agents/{agent_id}/approve-tool-call-generate",
            post(approval::decide_native),
        )
        .route(
            "/api/agents/{agent_id}/decline-tool-call-generate",
            post(approval::decide_native),
        )
        .route("/api/agents/{agent_id}/network", any(network::handle))
}

pub(super) const RESERVED_QUEUE_THREAD_ERROR: &str = "Thread is reserved for queued turns";

pub(super) fn queue_reserved(thread: &str) -> bool {
    thread.starts_with("scarlett-queue:")
}

const STABLE_UUID: &str = "00000000-0000-4000-8000-000000000000";

fn request_run_id(input: &Value) -> Result<String, String> {
    match input.get("runId") {
        Some(Value::String(run_id)) => Ok(run_id.clone()),
        Some(other) => Err(format!(
            "Invalid input: expected string, received {}",
            received_type(other)
        )),
        None => Ok(uuid::Uuid::new_v4().to_string()),
    }
}

pub(super) const NO_MODEL_ERROR: &str = "No model available: this run started without a controller session context, so no model selection could be resolved.";

const OBSERVATIONAL_MEMORY_THREAD_ERROR: &str = "ObservationalMemory (scope: 'thread') requires a threadId, but native generation received no memory.thread value. Provide a valid memory.thread and memory.resource in the request.";

fn received_type(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

#[cfg(test)]
#[derive(Clone)]
pub(super) struct ProviderEndpointOverride {
    pub base: String,
    pub key: String,
}

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    judge: Option<Extension<super::factory_stored_judge_runtime::StoredJudgeConfig>>,
    request: Request,
) -> Response {
    dispatch(storage, judge, request, None, None).await
}

#[derive(Clone)]
struct ScopedGeneration {
    scope: super::parity::mastra::stored_scope::StoredScope,
    auth: super::factory_request_auth::RequestAuth,
}

pub(in crate::units) async fn generate_scoped(
    storage: ProjectReads,
    judge: Option<Extension<super::factory_stored_judge_runtime::StoredJudgeConfig>>,
    scope: super::parity::mastra::stored_scope::StoredScope,
    user_id: &str,
    agent_id: &str,
    input: Value,
) -> Response {
    let headers = HeaderMap::new();
    let path = format!("/api/agents/{agent_id}/generate");
    if user_id.is_empty() || parse_path(&path).map(|(_, action)| action) != Some("generate") {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid scoped generation request"}),
            &headers,
        );
    }
    let auth = super::factory_request_auth::RequestAuth {
        user_id: user_id.to_owned(),
        org_id: scope.org_id().to_owned(),
    };
    let mut request = match Request::post(path)
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(input.to_string()))
    {
        Ok(request) => request,
        Err(_) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid scoped generation request"}),
                &headers,
            );
        }
    };
    request
        .extensions_mut()
        .insert(ScopedGeneration { scope, auth });
    dispatch(storage, judge, request, None, None).await
}

pub(super) async fn dispatch(
    storage: ProjectReads,
    judge: Option<Extension<super::factory_stored_judge_runtime::StoredJudgeConfig>>,
    request: Request,
    mut resume: Option<approval::Cursor>,
    reservation: Option<approval::Reservation>,
) -> Response {
    let path = request.uri().path().to_owned();
    let judge = judge.map_or_else(Default::default, |Extension(config)| config);
    let headers = request.headers().clone();
    let scoped = request.extensions().get::<ScopedGeneration>().cloned();
    let auth = scoped.as_ref().map_or_else(
        || resolve_request_auth(&request),
        |scoped| Ok(scoped.auth.clone()),
    );
    let Ok(auth) = auth else {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            &headers,
        );
    };
    let Some((agent_id, action)) = parse_path(&path) else {
        return plain_not_found(&headers);
    };
    let action = match &resume {
        Some(state) if state.stream => "stream",
        Some(_) => "generate",
        None => action,
    };
    if !matches!(
        action,
        "generate"
            | "stream"
            | "signals"
            | "send-message"
            | "queue-message"
            | "queue-signal"
            | "stream/ui"
    ) || request.method() != Method::POST
    {
        return plain_not_found(&headers);
    }
    let (parts, body) = request.into_parts();
    let recovery = parts.extensions.get::<queue::Recovery>().cloned();
    let scope = parts
        .extensions
        .get::<super::ProjectScope>()
        .cloned()
        .map(|scope| {
            scarlett_runtime::pg::memory_api::MemoryScope::new(scope.org_id(), scope.project_id())
        })
        .or_else(|| {
            let stored_scope = scoped
                .map(|scoped| scoped.scope)
                .or_else(|| {
                    super::parity::mastra::stored_scope::StoredScope::from_verified(&parts.extensions)
                })
                .or_else(|| {
                    super::parity::mastra::stored_scope::StoredScope::of(&parts.extensions).cloned()
                });
            stored_scope.map(|stored_scope| {
                scarlett_runtime::pg::memory_api::MemoryScope::new(
                    stored_scope.org_id(),
                    stored_scope.project_id(),
                )
            })
        });
    let Some(scope) = scope else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Session not found"}),
            &headers,
        );
    };
    let invalid_body = || {
        native_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error":"Request body too large"}),
            &headers,
        )
    };
    if body
        .size_hint()
        .upper()
        .is_some_and(|size| size > BODY_LIMIT as u64)
    {
        return invalid_body();
    }
    let bytes = match to_bytes(body, BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => return invalid_body(),
    };
    if bytes.is_empty() && resume.is_none() && action != "stream/ui" {
        return super::factory_scarlett_api_agents::root_not_expected("undefined", &headers);
    }
    let decoded = super::factory_scarlett_api_workflows::run_detail::decode_segment(agent_id);
    let agent_id = decoded.as_ref();
    let rendered = super::factory_scarlett_api_agents::rendered_agent("agents", agent_id);
    let input = match resume
        .as_mut()
        .map(|state| Ok(state.input.take()))
        .unwrap_or_else(|| serde_json::from_slice::<Value>(&bytes))
    {
        Ok(input) => input,
        Err(error) => {
            let text = String::from_utf8_lossy(&bytes);
            let message = json_parse_error(&text).unwrap_or_else(|| error.to_string());
            return invalid_request(&headers, "body", &message);
        }
    };
    if action == "stream/ui" {
        if !input
            .as_object()
            .is_some_and(|body| body.contains_key("messages"))
        {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Argument \"messages\" is required"}),
                &headers,
            );
        }
        match request::parse_turns(&input) {
            Turns::Native(_) => {}
            Turns::Invalid => return invalid_request(&headers, "messages", "Invalid input"),
            Turns::EmptyMessages => {
                return native_json(
                    StatusCode::BAD_REQUEST,
                    json!({"error":"Argument \"messages\" is required"}),
                    &headers,
                );
            }
            Turns::Failed(message) => {
                return invalid_request(&headers, "messages", &message);
            }
        }
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"This endpoint is deprecated. Please use the @legacy/ai-sdk package for uiMessage transformations"}),
            &headers,
        );
    }
    let until_idle =
        path.ends_with("/stream") && input.get("untilIdle").is_some_and(|v| v != false);
    let (input, pending) = match queue::decode(&storage, &scope, agent_id, action, input, &headers)
    {
        Ok(result) => result,
        Err(response) => return response,
    };
    if !matches!(
        action,
        "signals" | "send-message" | "queue-message" | "queue-signal"
    ) && agent_id != "code-agent"
    {
        let has_id = |key: &str| input.get(key).is_some_and(|value| !value.is_null());
        if has_id("threadId") != has_id("resourceId") || has_id("threadid") || has_id("resourceid")
        {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Both threadId or resourceId must be provided"}),
                &headers,
            );
        }
    }
    let action = if pending.is_some() {
        "generate"
    } else {
        action
    };
    if let Some(body) = input.as_object() {
        let issues = super::factory_scarlett_api_agents::validate_versions(body);
        if !issues.is_empty() {
            return super::factory_scarlett_api_stored_agents::invalid_issues(issues, &headers);
        }
    }
    let (agent, stored_model, tool_policy) = match rendered {
        Some(mut agent) => {
            browser::add_tools(&parts.extensions, agent_id, &mut agent);
            use super::factory_scarlett_api_stored_agents::models::Selections;
            let selections = parts
                .extensions
                .get::<std::sync::Arc<Selections>>()
                .map(AsRef::as_ref);
            let model = match Selections::generation(
                selections,
                Some(&stored_scope),
                agent_id,
                &agent,
                false,
            )
            .await
            {
                Ok(model) => model,
                Err(error) => return selection_unavailable(&error, &headers),
            };
            (agent, model, ToolPolicy::Unspecified)
        }
        None => match stored::resolve(
            &storage.pool,
            agent_id,
            &auth.user_id,
            stored::Options::new(&input, &parts, action, &stored_scope),
        )
        .await
        {
            Ok(stored) => (stored.config, Some(stored.model), stored.tool_policy),
            Err(error) => return stored::error_response(error, agent_id, &headers),
        },
    };
    #[cfg(test)]
    let tool_policy = parts
        .extensions
        .get::<ToolPolicy>()
        .copied()
        .unwrap_or(tool_policy);
    if memory::semantic_recall_requested(&agent["memory"])
        || input
            .get("memory")
            .is_some_and(memory::semantic_recall_requested)
    {
        return memory::semantic_recall_error(&headers);
    }
    let run_id = match request_run_id(&input) {
        Ok(run_id) => run_id,
        Err(message) => return invalid_request(&headers, "runId", &message),
    };
    let job = queue::Generation {
        storage,
        browser: browser::runtime(&parts.extensions, agent_id).cloned(),
        browser_scope: Some(stored_scope),
        auth,
        scope,
        judge,
        #[cfg(test)]
        endpoint_override: parts.extensions.get().cloned().map(Extension),
        headers,
        agent_id: agent_id.to_owned(),
        agent,
        stored_model,
        tool_policy,
        input,
        run_id,
        is_stream: action == "stream",
        resume,
        scope: parts.extensions.get().cloned(),
    };
    if until_idle {
        return idle::handle(job).await;
    }
    match (recovery, pending) {
        (Some(recovery), _) => queue::recover(job, recovery).await,
        (None, Some(pending)) => queue::submit(job, pending).await,
        (None, None) => execute(job, None, reservation).await,
    }
}

async fn execute(
    job: queue::Generation,
    scheduled: Option<queue::Scheduled>,
    reservation: Option<approval::Reservation>,
) -> Response {
    let queue::Generation {
        storage,
        browser,
        browser_scope,
        auth,
        scope,
        judge,
        #[cfg(test)]
        endpoint_override,
        headers,
        agent_id,
        agent,
        stored_model,
        tool_policy,
        input,
        run_id,
        is_stream,
        mut resume,
        scope,
    } = job;
    let agent_id = agent_id.as_str();
    let thread_target = input
        .get("memory")
        .and_then(Value::as_object)
        .and_then(|memory| memory.get("thread"));
    if thread_target
        .and_then(Value::as_str)
        .is_some_and(queue_reserved)
    {
        return native_json(
            StatusCode::CONFLICT,
            json!({"error": RESERVED_QUEUE_THREAD_ERROR}),
            &headers,
        );
    }
    if input
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|message| message.get("content").and_then(Value::as_array))
        .flatten()
        .any(|part| part.get("type").and_then(Value::as_str) == Some("function_call"))
    {
        return native_unavailable(&headers);
    }
    let turns = match parse_turns(&input) {
        Turns::Native(turns) => turns,
        Turns::Invalid => return invalid_request(&headers, "messages", "Invalid input"),
        Turns::EmptyMessages => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Argument \"messages\" is required"}),
                &headers,
            );
        }
        Turns::Failed(message) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":message}),
                &headers,
            );
        }
    };
    if let Some(active) = input.get("activeTools").filter(|active| !active.is_array()) {
        return invalid_request(
            &headers,
            "activeTools",
            &format!(
                "Invalid input: expected array, received {}",
                received_type(active)
            ),
        );
    }
    let Some((active, tools)) = active_tool_definitions(&input, &agent, tool_policy) else {
        return unavailable(&headers);
    };
    let model = match input.get("model") {
        None => stored_model.as_deref().unwrap_or(""),
        Some(model) => match model.as_str() {
            Some(model) => model,
            None => {
                return invalid_request(
                    &headers,
                    "model",
                    &format!(
                        "Invalid input: expected string, received {}",
                        received_type(model)
                    ),
                );
            }
        },
    };
    if model.is_empty() {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":NO_MODEL_ERROR}),
            &headers,
        );
    }
    let Some((provider_name, model_id)) = model.split_once('/').filter(|(_, id)| !id.is_empty())
    else {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":format!(
                "[Agent:{}] - Failed to resolve model configuration",
                agent["name"].as_str().unwrap_or_default()
            )}),
            &headers,
        );
    };
    #[cfg(test)]
    let endpoint_override = endpoint_override.as_ref().map(|ext| &ext.0);
    #[cfg(test)]
    let key_override = endpoint_override.map(|ext| ext.key.as_str());
    #[cfg(not(test))]
    let key_override = None;
    let route = match route::Route::resolve(
        &storage,
        &auth.user_id,
        provider_name,
        key_override.is_some(),
        &headers,
    )
    .await
    {
        Ok(Some(route)) => route,
        Ok(None) => {
            if key_override.is_none()
                && let Some(response) = missing_key_response(
                    provider_name,
                    model,
                    agent_id,
                    model_id,
                    is_stream,
                    &turns,
                    &run_id,
                    &headers,
                )
            {
                return response;
            }
            return match super::factory_scarlett_model_dispatch::unknown_provider_error(
                provider_name,
                model,
            ) {
                Some((status, error)) => native_json(status, json!({"error":error}), &headers),
                None => native_unavailable(&headers),
            };
        }
        Err(response) => return response,
    };
    let provider = route.provider();
    if input
        .get("requireToolApproval")
        .is_some_and(|v| !v.is_boolean())
    {
        return invalid_request(&headers, "requireToolApproval", "Expected a boolean");
    }
    if let Some(state) = &resume
        && state
            .calls
            .iter()
            .any(|call| !tools.iter().any(|tool| tool["name"] == call["toolName"]))
    {
        return native_json(
            StatusCode::CONFLICT,
            json!({"error":"Tool no longer available"}),
            &headers,
        );
    }
    let approval = approval::Gate::new(
        &storage.pool,
        &auth.user_id,
        agent_id,
        &run_id,
        model,
        &input,
        &agent,
        &tools,
        resume.as_ref(),
    );
    let system = match request::instructions(&input, &agent) {
        Ok(texts) => texts,
        Err(error) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":error}),
                &headers,
            );
        }
    };
    let instructions: Vec<&str> = system.iter().map(|entry| entry.text.as_ref()).collect();
    let browser_runtime = browser.filter(|_| {
        tools
            .iter()
            .any(|tool| tool["name"].as_str().and_then(browser::tool_name).is_some())
    });
    let browser = match (browser_runtime, browser_scope.as_ref()) {
        (Some(runtime), Some(scope)) => {
            Some(runtime.tools(scope, thread_target.and_then(Value::as_str)))
        }
        (Some(_), None) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":super::parity::mastra::stored_scope::PROJECT_REQUIRED}),
                &headers,
            );
        }
        (None, _) => None,
    };
    let browser_only = browser.is_some()
        && tools
            .iter()
            .all(|tool| tool["name"].as_str().and_then(browser::tool_name).is_some())
        && provider == AgentProvider::Native(WireKind::OpenAi);
    let code_agent_task_tools = agent_id == "code-agent"
        && !tools.is_empty()
        && tools.iter().all(|tool| {
            tool["name"].as_str().is_some_and(|name| {
                task_wire::task_name(name).is_some()
                    || (browser.is_some() && browser::tool_name(name).is_some())
            })
        });
    let task_stream = is_stream
        && code_agent_task_tools
        && input.get("memory").is_some()
        && matches!(provider, AgentProvider::Native(_));
    let code_agent_generate =
        !is_stream && code_agent_task_tools && provider == AgentProvider::Native(WireKind::OpenAi);
    let builder_stream = is_stream
        && agent_id == "workflow-builder"
        && input.get("memory").is_none()
        && (provider == AgentProvider::Native(WireKind::OpenAi)
            || (provider == AgentProvider::Native(WireKind::Anthropic) && !tools.is_empty()))
        && tools.iter().all(|tool| {
            tool["name"]
                .as_str()
                .and_then(super::factory_scarlett_api_agents::builder_name)
                .is_some()
        });
    if !task_stream
        && !code_agent_generate
        && !(is_stream && code_agent_task_tools)
        && !builder_stream
        && !browser_only
        && !tools.is_empty()
        && (is_stream
            || input.get("memory").is_some()
            || !matches!(provider, AgentProvider::Native(WireKind::OpenAi)))
    {
        return unavailable(&headers);
    }
    if input.get("memory").is_some() && !matches!(provider, AgentProvider::Native(_)) {
        return unavailable(&headers);
    }
    if resume.is_none()
        && let Some(response) = Journal::refuse_used(&storage.pool, &run_id, &headers).await
    {
        return response;
    }
    let (thread_guard, queued_signal) = match (reservation, scheduled) {
        (Some(reservation), _) => (reservation.start(), None),
        (None, Some(work)) => match work.start(&headers, &run_id).await {
            Ok((guard, signal)) => (guard, Some(signal)),
            Err(response) => return response,
        },
        (None, None) => {
            match queue::direct(&storage, &scope, agent_id, &input, &run_id, model, &headers).await
            {
                Ok(guard) => (guard, None),
                Err(response) => return response,
            }
        }
    };
    let cancelled = thread_guard.cancelled();
    let work: Pin<Box<dyn Future<Output = Response> + Send + '_>> = Box::pin(async {
        let memory = if input.get("memory").is_some() {
            let AgentProvider::Native(provider) = provider else {
                return unavailable(&headers);
            };
            let call = memory::Call {
                provider,
                agent_id,
                model_id,
                instructions: &instructions,
                stream: is_stream,
                read_only: memory::read_only_requested(&input["memory"], &agent["memory"]),
            };
            match memory::prepare(
                &storage.pool,
                &auth,
                &scope,
                &input,
                thread_target,
                &call,
                &turns,
                &headers,
            )
            .await
            {
                Ok(Some(memory)) => Some((memory, call)),
                Ok(None) if agent_id == "code-agent" => None,
                Ok(None) => return unavailable(&headers),
                Err(response) => return response,
            }
        } else {
            None
        };
        if agent_id == "code-agent" && memory.is_none() {
            if is_stream {
                return code_agent_stream_error(&turns, &run_id, &headers);
            }
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": format!(
                    "Processor workflow code-agent-output-processor failed with status: failed — {OBSERVATIONAL_MEMORY_THREAD_ERROR}; step processor:observational-memory: {OBSERVATIONAL_MEMORY_THREAD_ERROR}"
                )}),
                &headers,
            );
        }
        let attach_generate_tools = !is_stream && (browser_only || code_agent_generate);
        let request_wire = || {
            provider_request(
                provider,
                model_id,
                &instructions,
                &turns,
                is_stream,
                if attach_generate_tools { &[] } else { &tools },
                key_override,
            )
        };
        let (wire, stored, ephemeral) = match memory {
            Some((Memory::Stored { mut run, wire }, call)) => {
                if let Some(signal) = queued_signal {
                    run.attach_signal(signal);
                }
                (Ok(wire), Some((*run, call)), None)
            }
            Some((Memory::Ephemeral { thread, resource }, _)) => {
                (request_wire(), None, Some((thread, resource)))
            }
            None => (request_wire(), None, None),
        };
        let mut wire = match wire {
            Ok(wire) => wire,
            Err(error) => {
                tracing::warn!(%error, "native model provider body failed");
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":error.to_string()}),
                    &headers,
                );
            }
        };
        if matches!(provider, AgentProvider::Native(WireKind::OpenAi)) {
            response_text::apply_openai_instruction_roles(model_id, &mut wire.body);
        }
        let tenant = format!("org:{}:user:{}", auth.org_id, auth.user_id);
        let transport_policy = format!(
            "agent-generation:{}:{}:{}:{}",
            provider.name(),
            model_id,
            is_stream,
            key_override.is_some(),
        );
        let funding = call_funding::for_call(
            &storage.pool,
            scope.as_ref(),
            provider,
            model,
            agent_id,
            &run_id,
            call_funding::DIRECT_TIER,
        );
        #[cfg(not(test))]
        let endpoint = route.http(&mut wire, &tenant, &transport_policy, funding);
        #[cfg(test)]
        let endpoint = match endpoint_override {
            Some(fixture) => {
                match provider {
                    AgentProvider::Native(WireKind::OpenAi) => {
                        wire.headers
                            .insert("authorization".into(), format!("Bearer {}", fixture.key));
                    }
                    AgentProvider::Native(WireKind::Anthropic) => {
                        wire.headers.insert("x-api-key".into(), fixture.key.clone());
                    }
                    AgentProvider::Chat(_) => {}
                }
                Some(provider::loopback_http(&fixture.base, &mut wire))
            }
            None => route.http(&mut wire, &tenant, &transport_policy, funding),
        };
        let http = match endpoint {
            None => {
                return missing_key_response(
                    provider_name,
                    model,
                    agent_id,
                    model_id,
                    is_stream,
                    &turns,
                    &run_id,
                    &headers,
                )
                .unwrap_or_else(|| unavailable(&headers));
            }
            Some(Ok(http)) => http,
            Some(Err(error)) => return provider_transport_error(&error, &headers),
        };
        let mut claim = Claim {
            resume: resume.is_some(),
            pool: &storage.pool,
            agent_id,
            run_id: &run_id,
            owner: &auth.user_id,
            scope: thread_guard.scope(),
            tenant: Some(&scope),
            headers: &headers,
            journal: None,
        };
        if is_stream {
            let memory = match stored {
                Some((run, call)) => {
                    match memory::StreamTurn::start(
                        &storage.pool,
                        run,
                        &http,
                        &call,
                        &turns,
                        &mut wire,
                        &mut claim,
                    )
                    .await
                    {
                        Ok(turn) => Some(turn),
                        Err(memory::StreamStartError::Claim(response)) => return *response,
                        Err(error) => {
                            tracing::warn!(%error, "native agent stream memory preparation failed");
                            return memory::storage_failure(&headers);
                        }
                    }
                }
                None => None,
            };
            let mut journal = match claim.into_journal().await {
                Ok(journal) => journal,
                Err(response) => return response,
            };
            if let AgentProvider::Native(kind) = provider
                && (task_stream || (builder_stream && matches!(kind, WireKind::Anthropic)))
            {
                task_wire::attach(&mut wire, &tools, kind);
            }
            tool_policy.apply(&mut wire.body);
            if let AgentProvider::Native(kind) = provider {
                let scope = memory
                    .as_ref()
                    .map(memory::StreamTurn::thread_scope)
                    .or_else(|| {
                        ephemeral
                            .as_ref()
                            .map(|(thread, resource)| (resource.as_str(), thread.as_str()))
                    });
                request::apply_cache(
                    kind,
                    &system,
                    request::CacheContext {
                        model_id,
                        resource_id: scope.map(|(resource, _)| resource),
                        thread_id: scope.map(|(_, thread)| thread),
                        explicit_key: None,
                        allow_anthropic_top_up: memory
                            .as_ref()
                            .is_some_and(memory::StreamTurn::has_active_observations),
                    },
                    &mut wire.body,
                );
            }
            let response = if let Some(state) = resume.as_mut() {
                wire.body = state.wire.take();
                None
            } else {
                match http.send_stream(&wire).await {
                    Ok(response) if (200..300).contains(&response.status) => Some(response),
                    Ok(response) => {
                        journal.settle("failed").await;
                        return provider_status_error(response.status, &headers);
                    }
                    Err(error) => {
                        journal.settle("failed").await;
                        return provider_transport_error(&error, &headers);
                    }
                }
            };
            return stream::relay(stream::RelayInput {
                provider,
                upstream: response,
                approval,
                resume,
                agent_id,
                model_id,
                turns: &turns,
                headers: &headers,
                retry: (task_stream
                    || thread_guard.scope().is_some()
                    || builder_stream
                    || matches!(provider, AgentProvider::Native(WireKind::OpenAi)))
                .then_some((http, wire)),
                memory,
                subscription: Some(thread_guard),
                journal: Some(journal),
                builder: ((builder_stream && !tools.is_empty()) || browser.is_some()).then(|| {
                    BuilderStore {
                        browser,
                        pool: storage.pool.clone(),
                        scope: browser_scope.clone(),
                    }
                }),
                run_id: &run_id,
            })
            .await;
        }
        let mut journal = match claim.into_journal().await {
            Ok(journal) => journal,
            Err(response) => return response,
        };
        if attach_generate_tools {
            task_wire::attach(&mut wire, &tools, WireKind::OpenAi);
        }
        tool_policy.apply(&mut wire.body);
        let mut stored = stored.map(|(run, _)| run);
        let thread_scope = stored.as_ref().map(memory::Run::thread_scope).or_else(|| {
            ephemeral
                .as_ref()
                .map(|(thread, resource)| (resource.as_str(), thread.as_str()))
        });
        let warnings = match provider {
            AgentProvider::Native(kind) => request::apply_cache(
                kind,
                &system,
                request::CacheContext {
                    model_id,
                    resource_id: thread_scope.map(|(resource, _)| resource),
                    thread_id: thread_scope.map(|(_, thread)| thread),
                    explicit_key: None,
                    allow_anthropic_top_up: stored
                        .as_ref()
                        .is_some_and(memory::Run::has_active_observations),
                },
                &mut wire.body,
            ),
            AgentProvider::Chat(_) => Vec::new(),
        };
        let scoring = scoring::Selection::new(
            &input,
            &judge,
            Some(scope.project_id().to_string()),
            thread_scope,
        );
        let (provider_headers, provider_response) = if let Some(state) = resume.as_mut() {
            wire.body = state.wire.take();
            (HeaderMap::new(), state.response.take())
        } else {
            match response_text::send(&http, &wire, &headers).await {
                Ok(response) => response,
                Err(response) => {
                    journal.settle("failed").await;
                    thread_guard.finish("failed");
                    return response;
                }
            }
        };
        let (provider_headers, provider_response) = match follow_up::complete(
            &thread_guard,
            provider,
            &mut wire,
            &http,
            stored.as_mut(),
            &headers,
            (provider_headers, provider_response),
        )
        .await
        {
            Ok(reply) => reply,
            Err(error) => {
                journal.settle("failed").await;
                thread_guard.finish("failed");
                return error;
            }
        };
        let has_tool_calls = matches!(provider, AgentProvider::Native(WireKind::OpenAi))
            && responses_tool_loop::has_tool_calls(&provider_response);
        let result = if has_tool_calls && tool_policy == ToolPolicy::Disabled {
            Err(response_text::invalid_response(&headers))
        } else if has_tool_calls {
            let registered: Vec<&str> = tools
                .iter()
                .filter_map(|tool| tool.get("name").and_then(Value::as_str))
                .collect();
            let active_refs: Vec<&str> = active.iter().map(String::as_str).collect();
            let Some(scope) = browser_scope.as_ref() else {
                journal.settle("failed").await;
                thread_guard.finish("failed");
                return native_json(
                    StatusCode::BAD_REQUEST,
                    json!({"error":super::parity::mastra::stored_scope::PROJECT_REQUIRED}),
                    &headers,
                );
            };
            let scope = MemoryScope::new(scope.org_id(), scope.project_id());
            let mut knowledge = factory_agent_knowledge_context::verified_run(
                &scope,
                agent_id,
                stored.as_ref().map(memory::Run::thread_scope),
            );
            match factory_knowledge_binding::bind(
                &storage.pool,
                scope.org_id(),
                scope.project_id(),
                &agent,
                knowledge,
            )
            .await
            {
                Ok(bound) => knowledge = bound,
                Err(factory_knowledge_binding::BindingError::Denied(error)) => {
                    journal.settle("failed").await;
                    thread_guard.finish("failed");
                    return native_json(
                        StatusCode::FORBIDDEN,
                        json!({"error":error.0}),
                        &headers,
                    );
                }
                Err(factory_knowledge_binding::BindingError::Unavailable(error)) => {
                    tracing::error!(%error, "knowledge binding lookup failed");
                    journal.settle("failed").await;
                    thread_guard.finish("failed");
                    return native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error":"Knowledge binding lookup failed."}),
                        &headers,
                    );
                }
            }
            tool_run_result(
                &http,
                &wire,
                provider_response,
                &provider_headers,
                model_id,
                &turns,
                &active_refs,
                &registered,
                &BuilderStore {
                    pool: storage.pool.clone(),
                    browser,
                    scope: browser_scope.clone(),
                },
                approval.as_ref(),
                code_agent_generate,
                stored.map(|run| (&storage.pool, run)),
                &knowledge,
                &headers,
                &run_id,
            )
            .await
        } else if let Some(run) = stored {
            memory::complete(
                &storage.pool,
                run,
                &wire.body,
                &provider_response,
                &provider_headers,
                &headers,
                warnings,
                &run_id,
            )
            .await
        } else {
            match provider {
                AgentProvider::Native(WireKind::OpenAi) => Ok(openai::generate_body(
                    model_id,
                    &wire.body,
                    &turns,
                    &provider_response,
                    &provider_headers,
                    &run_id,
                )),
                AgentProvider::Native(WireKind::Anthropic) | AgentProvider::Chat(_) => {
                    match text_completion::generate_body(
                        provider,
                        model_id,
                        &wire.body,
                        &turns,
                        &provider_response,
                        &provider_headers,
                        warnings,
                        &run_id,
                    ) {
                        Ok(body) => Ok(match ephemeral {
                            Some((thread, resource)) => {
                                memory::attach_ids(body, &thread, &resource)
                            }
                            None => body,
                        }),
                        Err(_) if provider == AgentProvider::Chat(ChatProvider::Mistral) => {
                            Err(response_text::invalid_response(&headers))
                        }
                        Err(error) => Err(native_json(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            json!({"error":error}),
                            &headers,
                        )),
                    }
                }
            }
        };
        if result
            .as_ref()
            .is_ok_and(|body| body["finishReason"] == "suspended")
        {
            journal.settle("suspended").await;
            thread_guard.finish("suspended");
            return native_json(StatusCode::OK, result.unwrap_or_default(), &headers);
        }
        journal
            .settle(if result.is_ok() { "success" } else { "failed" })
            .await;
        thread_guard.finish(if result.is_ok() {
            "completed"
        } else {
            "failed"
        });
        let mut body = match result {
            Ok(body) => body,
            Err(response) => return response,
        };
        if let Some(scoring) = scoring {
            let identity = scoring::Identity {
                agent_id,
                agent_name: agent["name"].as_str().unwrap_or(agent_id),
                run_id: &run_id,
                provider,
            };
            scoring
                .complete(
                    &storage.pool,
                    &auth,
                    identity,
                    &turns,
                    &instructions,
                    &mut body,
                )
                .await;
        }
        native_json(StatusCode::OK, body, &headers)
    });
    tokio::select! {
        biased;
        _ = cancelled => native_json(StatusCode::CONFLICT, json!({"error":"Run aborted","runId":run_id}), &headers),
        response = work => response,
    }
}

fn selection_unavailable(error: &sqlx::Error, headers: &HeaderMap) -> Response {
    tracing::error!(%error, "agent model selection read failed");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"Error reading the agent model selection"}),
        headers,
    )
}

fn provider_status_error(status: u16, headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_GATEWAY,
        json!({"error":format!("Model provider returned HTTP {status}")}),
        headers,
    )
}

fn provider_transport_error(
    error: &scarlett_runtime::turn::FactoryError,
    headers: &axum::http::HeaderMap,
) -> Response {
    tracing::warn!(%error, "native model provider request failed");
    native_json(
        StatusCode::BAD_GATEWAY,
        json!({"error":"Model provider request failed"}),
        headers,
    )
}

#[allow(clippy::too_many_arguments)]
async fn tool_run_result(
    http: &RigHttp,
    wire: &WireRequest,
    first: Value,
    response_headers: &HeaderMap,
    model_id: &str,
    turns: &[request::Turn<'_>],
    active: &[&str],
    registered: &[&str],
    builder: &BuilderStore,
    approval: Option<&approval::Gate>,
    code_agent_generate: bool,
    memory: Option<(&sqlx::PgPool, memory::Run)>,
    knowledge: &KnowledgeExecutionContext,
    headers: &HeaderMap,
    run_id: &str,
) -> Result<Value, Response> {
    let (mut steps, continuation_error) = match responses_tool_loop::run_classified(
        |request| async move {
            let reply = http.send_raw(&request).await?;
            if !(200..300).contains(&reply.status) {
                return Err(scarlett_runtime::turn::FactoryError::new(format!(
                    "provider answered {} during a tool step",
                    reply.status
                )));
            }
            let body = serde_json::from_slice(&reply.body).map_err(|_| {
                scarlett_runtime::turn::FactoryError::new("Invalid response from model provider")
            })?;
            Ok((body, completion::provider_headers(&reply.headers)))
        },
        wire,
        (first, completion::provider_headers(response_headers)),
        &BuilderResolver {
            registered,
            builder,
            approval,
            task_tools: code_agent_generate,
            task_thread: memory.as_ref().and_then(|(_, run)| run.task_thread()),
            task_read_only: memory.as_ref().is_some_and(|(_, run)| run.read_only()),
            knowledge,
        },
        active,
    )
    .await
    {
        Ok(steps) => (steps, None),
        Err(responses_tool_loop::Error::Continuation { error, completed }) => {
            (*completed, Some(provider_transport_error(&error, headers)))
        }
        // A later tool could not be run; the earlier ones did, so keep them.
        Err(responses_tool_loop::Error::Resolve {
            completed: Some(completed),
            ..
        }) => (*completed, Some(unavailable(headers))),
        Err(responses_tool_loop::Error::Suspended { step, round }) => {
            return approval
                .ok_or_else(|| unavailable(headers))?
                .suspend_generate(*step, round, headers)
                .await;
        }
        Err(responses_tool_loop::Error::Resolve { .. }) => return Err(unavailable(headers)),
        Err(responses_tool_loop::Error::Step(error)) => {
            return Err(provider_transport_error(&error, headers));
        }
    };
    for step in steps.rest_mut() {
        js_numbers(&mut step.response);
    }
    let user_at = chrono::Utc::now();
    let now = memory
        .as_ref()
        .map_or(user_at, |(_, run)| run.reply_at(user_at));
    let message_id = uuid::Uuid::new_v4().to_string();
    let created_at = now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let user_turn_text = turns
        .iter()
        .rev()
        .find(|turn| turn.role == "user")
        .map(|turn| turn.text());
    let user_text = user_turn_text.as_deref().unwrap_or("");
    let ctx = Context {
        model_id,
        user_text,
        created_at: &created_at,
        timestamp: now.timestamp_millis(),
        run_id,
        message_id: &message_id,
        estimate: memory.as_ref().and_then(|(_, run)| run.estimator()),
    };
    let body = match project(&steps, &ctx) {
        Ok(body) => body,
        Err(error) => return Err(provider_transport_error(&error, headers)),
    };
    let result = match memory {
        Some((pool, run)) => run.complete_tools(pool, user_at, &ctx, body, headers).await,
        None => Ok(body),
    };
    if let Some(failure) = continuation_error {
        if result.is_err() {
            tracing::error!("Could not save tool history after a tool loop failed partway");
        } else if let Some(gate) = approval
            && let Err(error) = gate.release_checkpoint().await
        {
            tracing::error!(%error, "Could not settle approval after the tool loop failed");
        }
        return Err(failure);
    }
    let body = result?;
    if let Some(gate) = approval {
        gate.release_checkpoint()
            .await
            .map_err(|error| approval::storage_error(error, headers))?;
    }
    Ok(body)
}

fn parse_path(path: &str) -> Option<(&str, &str)> {
    let rest = path.strip_prefix("/api/agents/")?;
    let (agent_id, action) = rest.split_once('/')?;
    if agent_id.contains('/') {
        return None;
    }
    (!action.contains('/') || action == "stream/ui" || action == "network/approval")
        .then_some((agent_id, action))
}

fn plain_not_found(headers: &HeaderMap) -> Response {
    let mut response = (StatusCode::NOT_FOUND, "404 Not Found").into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=UTF-8"),
    );
    super::factory_health::add_cors(headers, response.headers_mut());
    response
}

#[allow(clippy::too_many_arguments)]
fn missing_key_response(
    provider: &str,
    model: &str,
    agent_id: &str,
    model_id: &str,
    is_stream: bool,
    turns: &[request::Turn<'_>],
    run_id: &str,
    headers: &HeaderMap,
) -> Option<Response> {
    let (status, error) =
        super::factory_scarlett_model_dispatch::missing_models_dev_api_key(provider, model)?;
    Some(if is_stream {
        stream_events::missing_key_stream_error(
            turns, agent_id, provider, model_id, &error, run_id, headers,
        )
    } else {
        native_json(status, json!({"error":error}), headers)
    })
}

fn unavailable(headers: &HeaderMap) -> Response {
    if let Some(error) = provider::unsafe_gateway_override() {
        return provider_transport_error(error, headers);
    }
    native_unavailable(headers)
}

fn native_unavailable(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_IMPLEMENTED,
        json!({"error":"native_route_unavailable"}),
        headers,
    )
}

#[cfg(test)]
#[path = "factory-scarlett-api-agent-generate/tool_failure_tests.rs"]
mod tool_failure_tests;

#[cfg(test)]
#[path = "factory-scarlett-api-agent-generate/anthropic_listing_tests.rs"]
mod anthropic_listing_tests;

#[cfg(test)]
#[path = "factory-scarlett-api-agent-generate/run_id_tests.rs"]
mod run_id_tests;

#[cfg(test)]
#[path = "factory-scarlett-api-agent-generate/run_id_front_door_tests.rs"]
mod run_id_front_door_tests;

#[cfg(test)]
#[path = "factory-scarlett-api-agent-generate/stored_agent_tests.rs"]
mod stored_agent_tests;
