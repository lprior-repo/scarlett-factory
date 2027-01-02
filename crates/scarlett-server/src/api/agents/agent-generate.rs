#![forbid(unsafe_code)]

use axum::body::{HttpBody, to_bytes};
use axum::extract::{Extension, Request};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};

use serde_json::{Value, json};

use scarlett_core::contracts::v8_json_diagnostic::json_parse_error;

use super::browser;
use super::request_auth::resolve_request_auth;
use super::agents::{BuilderResolver, BuilderStore};
use super::stored_agents::tool_policy::ToolPolicy;
use super::{ProjectReads, native_json, native_raw_json};
use scarlett_runtime::knowledge_context::KnowledgeExecutionContext;

#[path = "agent-generate/approval.rs"]
pub(super) mod approval;
#[path = "agent-generate/attachment.rs"]
mod attachment;
#[path = "agent-generate/code_agent.rs"]
mod code_agent;
#[path = "agent-generate/completion.rs"]
mod completion;
#[path = "agent-generate/enhance.rs"]
pub(super) mod enhance;
#[path = "agent-generate/idle.rs"]
mod idle;
#[path = "agent-generate/hooks.rs"]
pub(in crate::units) mod hooks;
#[path = "agent-generate/memory.rs"]
mod memory;
#[path = "agent-generate/personal_data.rs"]
pub(in crate::units) mod personal_data;
#[path = "agent-generate/thread_metadata.rs"]
mod thread_metadata;
#[path = "agent-generate/preparation.rs"]
mod preparation;
#[path = "agent-generate/model_settings.rs"]
mod model_settings;
#[path = "agent-generate/observer_commit.rs"]
mod observer_commit;
#[path = "agent-generate/observer_provider.rs"]
mod observer_provider;
#[path = "agent-generate/text_completion.rs"]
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
#[path = "agent-generate/openai.rs"]
mod openai;
#[path = "agent-generate/openai_diagnostic.rs"]
mod openai_diagnostic;
use scarlett_runtime::turn::provider_endpoint as provider;
#[path = "agent-generate/follow_up.rs"]
mod follow_up;
#[path = "agent-generate/network.rs"]
pub(super) mod network;
#[path = "agent-generate/queue.rs"]
mod queue;
pub(crate) use queue::run_queue_recovery;
#[cfg(test)]
pub(in crate::units) use queue::{
    expire as expire_agent_queue, recover_due as recover_agent_queue_due,
    status as agent_queue_status,
};
#[path = "agent-generate/request.rs"]
mod request;
#[path = "agent-generate/route.rs"]
mod route;
#[path = "agent-generate/runner.rs"]
mod runner;
#[path = "agent-generate/scoring.rs"]
pub(super) mod scoring;
#[path = "agent-generate/skill_context.rs"]
mod skill_context;
#[path = "agent-generate/stored.rs"]
mod stored;
#[path = "agent-generate/stream.rs"]
pub(super) mod stream;
#[path = "agent-generate/stream_pacing.rs"]
mod stream_pacing;
#[path = "agent-generate/stream_batch.rs"]
mod stream_batch;
#[path = "agent-generate/stream_events.rs"]
mod stream_events;
#[path = "agent-generate/task_events.rs"]
mod task_events;
#[path = "agent-generate/task_wire.rs"]
mod task_wire;
#[path = "agent-generate/tokenx.rs"]
mod tokenx;
#[path = "agent-generate/usage.rs"]
mod usage;

use completion::invalid_request;
use request::{Turns, parse_turns};
use scarlett_runtime::turn::provider::WireRequest;
use scarlett_runtime::turn::responses_tool_loop;
use scarlett_runtime::turn::responses_tool_projection::{Context, project};
use scarlett_runtime::turn::rig_boundary::ChatProvider;
use scarlett_runtime::turn::rig_http::RigHttp;
use scarlett_runtime::turn::turn_wire::WireKind;
use usage::js_numbers;

#[path = "agent-generate/call_funding.rs"]
pub(in crate::units) mod call_funding;
#[path = "agent-generate/response_cache.rs"]
mod response_cache;
#[path = "agent-generate/response_text.rs"]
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

pub(super) const RESERVED_QUEUE_THREAD_ERROR: &str = "Thread is reserved for queued turns";

pub(super) fn queue_reserved(thread: &str) -> bool {
    thread.starts_with("scarlett-queue:")
}

const STABLE_UUID: &str = "00000000-0000-4000-8000-000000000000";

fn request_run_id(input: &Value) -> Result<String, String> {
    match input.get("runId") {
        Some(Value::String(run_id)) => {
            if scarlett_runtime::turn::funded_http::valid_run_id(run_id) {
                Ok(run_id.clone())
            } else {
                Err("runId must contain 1 to 256 bytes, non-whitespace and no control characters".to_owned())
            }
        }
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
    judge: Option<Extension<super::stored_judge_runtime::StoredJudgeConfig>>,
    request: Request,
) -> Response {
    dispatch(storage, judge, request, None, None).await
}

#[derive(Clone)]
struct ScopedGeneration {
    scope: super::contract::agent_api::stored_scope::StoredScope,
    auth: super::request_auth::RequestAuth,
}

pub(in crate::units) async fn generate_scoped(
    storage: ProjectReads,
    judge: Option<Extension<super::stored_judge_runtime::StoredJudgeConfig>>,
    scope: super::contract::agent_api::stored_scope::StoredScope,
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
    let auth = super::request_auth::RequestAuth {
        user_id: user_id.to_owned(),
        org_id: scope.org_id().to_owned(),
        project_id: None,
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
    judge: Option<Extension<super::stored_judge_runtime::StoredJudgeConfig>>,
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
        None if action == "stream-legacy" => "stream",
        None => action,
    };
    if !matches!(
        action,
        "generate"
            | "prepare"
            | "stream"
            | "stream-until-idle"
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
        .get::<super::contract::ProjectScope>()
        .cloned()
        .map(|scope| {
            scarlett_runtime::pg::memory_api::MemoryScope::new(scope.org_id(), scope.project_id())
        })
        .or_else(|| {
            let stored_scope = scoped
                .as_ref()
                .map(|scoped| scoped.scope.clone())
                .or_else(|| {
                    super::contract::agent_api::stored_scope::StoredScope::from_verified(&parts.extensions)
                })
                .or_else(|| {
                    super::contract::agent_api::stored_scope::StoredScope::of(&parts.extensions).cloned()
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
        return super::agents::root_not_expected("undefined", &headers);
    }
    let decoded = super::workflows::run_detail::decode_segment(agent_id);
    let agent_id = decoded.as_ref();
    let rendered = super::agents::rendered_agent("agents", agent_id);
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
    let until_idle = path.ends_with("/stream-until-idle")
        || path.ends_with("/resume-stream-until-idle")
        || (path.ends_with("/stream") && input.get("untilIdle").is_some_and(|v| v != false));
    let (input, pending) = match queue::decode(&storage, &scope, agent_id, action, input, &headers)
    {
        Ok(result) => result,
        Err(response) => return response,
    };
    if action != "signals" && agent_id != "code-agent" {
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
        let issues = super::agents::validate_versions(body);
        if !issues.is_empty() {
            return super::stored_agents::invalid_issues(issues, &headers);
        }
    }
    let stored_scope = scoped
        .as_ref()
        .map(|scoped| scoped.scope.clone())
        .or_else(|| {
            super::contract::agent_api::stored_scope::StoredScope::from_verified(&parts.extensions)
        })
        .or_else(|| {
            super::contract::agent_api::stored_scope::StoredScope::of(&parts.extensions).cloned()
        })
        .unwrap_or_else(|| {
            super::contract::agent_api::stored_scope::StoredScope::new(
                scope.org_id().to_owned(),
                scope.project_id(),
                auth.user_id.clone(),
            )
        });
    let (mut agent, stored_model, tool_policy) = match rendered {
        Some(mut agent) => {
            browser::add_tools(&parts.extensions, agent_id, &mut agent);
            use super::stored_agents::models::Selections;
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
    let configured_browser = agent_id != "code-agent" && browser::enabled(&agent["browser"]);
    if configured_browser {
        if parts.extensions.get::<std::sync::Arc<browser::Runtime>>().is_none() {
            return native_json(StatusCode::SERVICE_UNAVAILABLE, json!({"error":"Browser runtime is unavailable"}), &headers);
        }
        browser::add_stored_tools(&mut agent);
    }
    #[cfg(test)]
    let tool_policy = parts
        .extensions
        .get::<ToolPolicy>()
        .copied()
        .unwrap_or(tool_policy);
    let mut input = input;
    let registry = parts.extensions.get::<std::sync::Arc<super::processor_registry::ProcessorRegistry>>();
    if personal_data::declared(&agent) && !registry.is_some_and(|registry| personal_data::configured(&agent, registry)) {
        return invalid_request(&headers, "messages", "Invalid personal data processor configuration");
    }
    if let Some(registry) = registry
        && personal_data::configured(&agent, registry) {
        if pending.is_some() || recovery.is_some() || resume.is_some() {
            return invalid_request(&headers, "messages", "Personal data filtering is unavailable for queued or resumed runs");
        }
        if personal_data::apply(&mut agent, &mut input, registry).is_err() {
            return invalid_request(&headers, "messages", "Personal data filtering requires text-only messages");
        }
    }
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
    if action == "prepare" {
        return preparation::respond(
            &input,
            preparation::Agent {
                id: agent_id,
                config: &agent,
                model: stored_model.as_deref(),
                tool_policy,
            },
            &run_id,
            &headers,
        );
    }
    let job = queue::Generation {
        storage,
        browser: if configured_browser { parts.extensions.get::<std::sync::Arc<browser::Runtime>>().cloned() } else { browser::runtime(&parts.extensions, agent_id).cloned() },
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
        is_stream: matches!(action, "stream" | "stream-until-idle"),
        resume,
        funding_scope: parts.extensions.get().cloned(),
        stop_when: parts.extensions.get().cloned(),
        on_suspended: parts.extensions.get().cloned(),
    };
    if until_idle {
        return idle::handle(job, reservation).await;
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
    runner::execute(job, scheduled, reservation).await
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
    if let Some(approval) = error.agent_goal_approval() {
        return native_json(
            StatusCode::PAYMENT_REQUIRED,
            json!({"error":"Goal budget needs owner approval", "code":"cost_approval_required",
                   "callId":approval.call_id,"approvalId":approval.approval_id}),
            headers,
        );
    }
    if error.answered_status() == Some(409) {
        return native_json(StatusCode::CONFLICT, json!({"error": error.to_string()}), headers);
    }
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
    follow_ups: Option<&super::agent_subscribe::ThreadRunGuard>,
    mut delivered: Vec<super::agent_subscribe::FollowUp>,
) -> Result<Value, Response> {
    let (current_steps, continuation_error) = match responses_tool_loop::run_classified(
        |mut request| {
            let pending = follow_ups.map_or_else(Vec::new, |guard| guard.take_follow_ups());
            let extension = if pending.is_empty() {
                Ok(())
            } else {
                let result = follow_up::extend(&mut request, AgentProvider::Native(WireKind::OpenAi), "", &pending);
                delivered.extend(pending);
                result
            };
            async move {
                extension.map_err(|()| scarlett_runtime::turn::FactoryError::new("Could not append pending follow-ups"))?;
                http.advance_funded_call()?;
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
                Ok((request, (body, completion::provider_headers(&reply.headers))))
            }
        },
        wire,
        (first, completion::provider_headers(response_headers)),
        &BuilderResolver {
            registered,
            builder,
            approval,
            task_tools: code_agent_generate,
            lease: memory.as_ref().and_then(|(_, run)| run.tool_lease()),
            task_thread: memory.as_ref().and_then(|(_, run)| run.task_thread()),
            task_scope: memory.as_ref().map(|(_, run)| run.task_tenant()),
            task_read_only: memory.as_ref().is_some_and(|(_, run)| run.read_only()),
            knowledge,
        },
        active,
    )
    .await
    {
        Ok(steps) => (Some(steps), Ok(())),
        Err(responses_tool_loop::Error::Continuation { error, completed }) => {
            (Some(*completed), Err(provider_transport_error(&error, headers)))
        }
        Err(responses_tool_loop::Error::Resolve { completed, .. }) => {
            (completed.map(|steps| *steps), Err(unavailable(headers)))
        }
        Err(responses_tool_loop::Error::Suspended { step, round, completed }) => {
            return approval
                .ok_or_else(|| unavailable(headers))?
                .suspend_generate(*step, round, completed, headers, http.funded_round(), delivered)
                .await;
        }
        Err(responses_tool_loop::Error::Step(error)) => {
            (None, Err(provider_transport_error(&error, headers)))
        }
    };
    let mut memory = memory;
    if let Some((_, run)) = memory.as_mut() && !delivered.is_empty() {
        run.append_follow_ups("", delivered);
    }
    let mut steps = match current_steps {
        Some(mut steps) => {
            if let Some(gate) = approval {
                gate.project_steps(&mut steps);
            }
            steps
        }
        None => match approval.and_then(approval::Gate::prior_steps) {
            Some(steps) => steps,
            None => return Err(continuation_error.err().unwrap_or_else(|| unavailable(headers))),
        },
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
    if let Err(failure) = continuation_error {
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
    (!action.contains('/') || matches!(action, "stream/ui" | "network/approval"))
        .then_some((agent_id, action))
}

fn plain_not_found(headers: &HeaderMap) -> Response {
    let mut response = (StatusCode::NOT_FOUND, "404 Not Found").into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=UTF-8"),
    );
    super::health::add_cors(headers, response.headers_mut());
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
        super::scarlett_model_dispatch::missing_models_dev_api_key(provider, model)?;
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
#[path = "agent-generate/tool_failure_tests.rs"]
mod tool_failure_tests;

#[cfg(test)]
#[path = "agent-generate/anthropic_listing_tests.rs"]
mod anthropic_listing_tests;

#[cfg(test)]
#[path = "agent-generate/run_id_tests.rs"]
mod run_id_tests;

#[cfg(test)]
#[path = "agent-generate/run_id_front_door_tests.rs"]
mod run_id_front_door_tests;

#[cfg(test)]
#[path = "agent-generate/stored_agent_tests.rs"]
mod stored_agent_tests;
