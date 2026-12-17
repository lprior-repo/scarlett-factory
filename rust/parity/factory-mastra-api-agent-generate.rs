#![forbid(unsafe_code)]

use axum::body::{HttpBody, to_bytes};
use axum::extract::{Extension, Request};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};

use serde_json::{Value, json};

use mastra_contracts::v8_json_diagnostic::json_parse_error;

use super::factory_mastra_api_stored_agents::tool_policy::ToolPolicy;
use super::factory_request_auth::resolve_request_auth;
use super::{ProjectReads, native_json, native_raw_json};

#[path = "factory-mastra-api-agent-generate/attachment.rs"]
mod attachment;
#[path = "factory-mastra-api-agent-generate/code_agent.rs"]
mod code_agent;
#[path = "factory-mastra-api-agent-generate/completion.rs"]
mod completion;
#[path = "factory-mastra-api-agent-generate/deprecated.rs"]
mod deprecated;
#[path = "factory-mastra-api-agent-generate/memory.rs"]
mod memory;
#[path = "factory-mastra-api-agent-generate/observer_commit.rs"]
mod observer_commit;
#[path = "factory-mastra-api-agent-generate/observer_provider.rs"]
mod observer_provider;
#[path = "factory-mastra-api-agent-generate/text_completion.rs"]
mod text_completion;
pub(super) use deprecated::{gone_stream_vnext, refused_stream_ui};
pub(super) use memory::notification;
#[path = "factory-mastra-api-agent-generate/openai.rs"]
mod openai;
#[path = "factory-mastra-api-agent-generate/openai_diagnostic.rs"]
mod openai_diagnostic;
use factory_turn::provider_endpoint as provider;
#[path = "factory-mastra-api-agent-generate/request.rs"]
mod request;
#[path = "factory-mastra-api-agent-generate/scoring.rs"]
pub(super) mod scoring;
#[path = "factory-mastra-api-agent-generate/stored.rs"]
mod stored;
#[path = "factory-mastra-api-agent-generate/stream.rs"]
mod stream;
#[path = "factory-mastra-api-agent-generate/stream_events.rs"]
mod stream_events;
#[path = "factory-mastra-api-agent-generate/task_events.rs"]
mod task_events;
#[path = "factory-mastra-api-agent-generate/task_wire.rs"]
mod task_wire;
#[path = "factory-mastra-api-agent-generate/tokenx.rs"]
mod tokenx;
#[path = "factory-mastra-api-agent-generate/usage.rs"]
mod usage;

use code_agent::code_agent_stream_error;
use completion::invalid_request;
use factory_turn::provider::WireRequest;
use factory_turn::responses_tool_loop;
use factory_turn::responses_tool_projection::{Context, project};
use factory_turn::rig_boundary::ChatProvider;
use factory_turn::rig_http::RigHttp;
use factory_turn::turn_wire::WireKind;
use memory::Memory;
use openai::output_text;
use provider::provider_http;
use request::{Turns, active_tool_definitions, parse_turns, provider_request};
use usage::js_numbers;

#[path = "factory-mastra-api-agent-generate/response_text.rs"]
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

const BODY_LIMIT: usize = 4 * 1024 * 1024;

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

const NO_MODEL_ERROR: &str = "No model available: this run started without a controller session context, so no model selection could be resolved.";

const CODE_AGENT_PROCESSOR_ERROR: &str = "Processor workflow code-agent-output-processor failed with status: failed — ObservationalMemory (scope: 'thread') requires a threadId, but none was found in RequestContext or MessageList. Ensure the agent is configured with Memory and a valid threadId is provided.; step processor:observational-memory: ObservationalMemory (scope: 'thread') requires a threadId, but none was found in RequestContext or MessageList. Ensure the agent is configured with Memory and a valid threadId is provided.";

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
    #[cfg(test)] endpoint_override: Option<Extension<ProviderEndpointOverride>>,
    request: Request,
) -> Response {
    let path = request.uri().path().to_owned();
    let judge = judge.map_or_else(Default::default, |Extension(config)| config);
    let headers = request.headers().clone();
    let Ok(auth) = resolve_request_auth(&request) else {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            &headers,
        );
    };
    let Some((agent_id, action, framing)) = parse_path(&path) else {
        return plain_not_found(&headers);
    };
    if !matches!(action, "generate" | "stream") || request.method() != Method::POST {
        return plain_not_found(&headers);
    }
    let (parts, body) = request.into_parts();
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
    if bytes.is_empty() {
        return super::factory_mastra_api_agents::root_not_expected("undefined", &headers);
    }
    let rendered = super::factory_mastra_api_agents::rendered_agent("agents", agent_id);
    let input = match serde_json::from_slice::<Value>(&bytes) {
        Ok(input) => input,
        Err(error) => {
            let text = String::from_utf8_lossy(&bytes);
            let message = json_parse_error(&text).unwrap_or_else(|| error.to_string());
            return invalid_request(&headers, "body", &message);
        }
    };
    let (agent, stored_model, tool_policy) = match rendered {
        Some(agent) => (agent, None, ToolPolicy::Unspecified),
        None => match stored::resolve(
            &storage.pool,
            agent_id,
            &auth.user_id,
            stored::Options::new(&input, &parts, action),
        )
        .await
        {
            Ok(stored) => {
                let model = format!("openai/{}", stored.model);
                (stored.config, Some(model), stored.tool_policy)
            }
            Err(error) => return stored::error_response(error, agent_id, &headers),
        },
    };
    // Reserve the whole namespace, including malformed incarnation IDs, before any direct start.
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
        Turns::Unsupported => return unavailable(&headers),
    };
    let run_id = match request_run_id(&input) {
        Ok(run_id) => run_id,
        Err(message) => return invalid_request(&headers, "runId", &message),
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
    let tools = match active_tool_definitions(&input, &agent, tool_policy) {
        Some(tools) => tools,
        None => return unavailable(&headers),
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
    let Some((provider, model_id)) = model.split_once('/').filter(|(_, id)| !id.is_empty()) else {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":format!(
                "[Agent:{}] - Failed to resolve model configuration",
                agent["name"].as_str().unwrap_or_default()
            )}),
            &headers,
        );
    };
    let provider_name = provider;
    #[cfg(test)]
    let endpoint_override = endpoint_override.as_ref().map(|ext| &ext.0);
    #[cfg(test)]
    let key_override = endpoint_override.map(|ext| ext.key.as_str());
    #[cfg(not(test))]
    let key_override = None;
    let provider = match provider {
        "openai" => AgentProvider::Native(WireKind::OpenAi),
        "anthropic" => AgentProvider::Native(WireKind::Anthropic),
        _ => {
            if let Some(error) = provider::unsafe_gateway_override() {
                return provider_transport_error(error, &headers);
            }
            if key_override.is_none()
                && let Some(response) = missing_key_response(
                    provider,
                    model,
                    agent_id,
                    model_id,
                    action == "stream",
                    &turns,
                    &run_id,
                    &headers,
                )
            {
                return response;
            }
            if let Some(chat) = ChatProvider::from_id(provider)
                && (key_override.is_some()
                    || factory_turn::models_dev::api_key(provider).is_some())
            {
                if turns
                    .iter()
                    .flat_map(|turn| &turn.parts)
                    .any(|part| part.text().is_none())
                {
                    return native_unavailable(&headers);
                }
                AgentProvider::Chat(chat)
            } else if let Some((status, error)) =
                super::factory_mastra_model_dispatch::unknown_provider_error(provider, model)
            {
                return native_json(status, json!({"error":error}), &headers);
            } else {
                return native_unavailable(&headers);
            }
        }
    };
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
    let is_stream = action == "stream";
    let task_stream = is_stream
        && agent_id == "code-agent"
        && input.get("memory").is_some()
        && !tools.is_empty()
        && tools.iter().all(|tool| {
            tool["name"]
                .as_str()
                .and_then(task_wire::task_name)
                .is_some()
        });
    let listing_stream = is_stream
        && agent_id == "workflow-builder"
        && input.get("memory").is_none()
        && (provider == AgentProvider::Native(WireKind::OpenAi)
            || (provider == AgentProvider::Native(WireKind::Anthropic) && !tools.is_empty()))
        && tools.iter().all(|tool| {
            tool["name"]
                .as_str()
                .and_then(super::factory_mastra_api_agents::listing_name)
                .is_some()
        });
    if !task_stream
        && !listing_stream
        && !tools.is_empty()
        && (is_stream
            || input.get("memory").is_some()
            || !matches!(provider, AgentProvider::Native(WireKind::OpenAi)))
    {
        return unavailable(&headers);
    }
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
        };
        match memory::prepare(
            &storage.pool,
            &auth,
            &input,
            thread_target,
            &call,
            &turns,
            &headers,
        )
        .await
        {
            Ok(Some(memory)) => Some((memory, call)),
            Ok(None) => return unavailable(&headers),
            Err(response) => return response,
        }
    } else {
        None
    };
    if agent_id == "code-agent" && memory.is_none() {
        if action == "stream" {
            return code_agent_stream_error(&turns, &run_id, &headers);
        }
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":CODE_AGENT_PROCESSOR_ERROR}),
            &headers,
        );
    }
    let request_wire = || {
        provider_request(
            provider,
            model_id,
            &instructions,
            &turns,
            is_stream,
            &tools,
            key_override,
        )
    };
    let (wire, stored, ephemeral) = match memory {
        Some((Memory::Stored { run, wire }, call)) => (Ok(wire), Some((*run, call)), None),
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
    let endpoint = |wire: &mut WireRequest| match provider {
        AgentProvider::Native(kind) => provider_http(kind, wire),
        AgentProvider::Chat(chat) => Some(provider::chat_http(chat, wire)),
    };
    #[cfg(not(test))]
    let endpoint = endpoint(&mut wire);
    #[cfg(test)]
    let endpoint = match endpoint_override {
        Some(fixture) => Some(provider::loopback_http(&fixture.base, &mut wire)),
        None => endpoint(&mut wire),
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
    if is_stream {
        let memory = match stored {
            Some((run, call)) => {
                match memory::StreamTurn::start(&storage.pool, run, &http, &call, &turns, &mut wire)
                    .await
                {
                    Ok(turn) => Some(turn),
                    Err(error) => {
                        tracing::warn!(%error, "native agent stream memory preparation failed");
                        return memory::storage_failure(&headers);
                    }
                }
            }
            None => None,
        };
        if let AgentProvider::Native(kind) = provider {
            request::apply_cache(kind, &system, &mut wire.body);
            if task_stream || (listing_stream && matches!(kind, WireKind::Anthropic)) {
                task_wire::attach(&mut wire, &tools, kind);
            }
        }
        tool_policy.apply(&mut wire.body);
        let response = match http.send_stream(&wire).await {
            Ok(response) if (200..300).contains(&response.status) => response,
            Ok(response) => return provider_status_error(response.status, &headers),
            Err(error) => return provider_transport_error(&error, &headers),
        };
        let thread_scope = memory
            .as_ref()
            .map(|turn| {
                let (resource, thread) = turn.thread_scope();
                (resource.to_owned(), thread.to_owned())
            })
            .or_else(|| {
                ephemeral
                    .as_ref()
                    .map(|(thread, resource)| (resource.clone(), thread.clone()))
            });
        return stream::relay(stream::RelayInput {
            provider,
            upstream: response,
            agent_id,
            model_id,
            turns: &turns,
            headers: &headers,
            retry: (task_stream
                || listing_stream
                || matches!(provider, AgentProvider::Native(WireKind::OpenAi)))
            .then_some((http, wire)),
            memory,
            thread_scope,
            framing,
            run_id: &run_id,
        })
        .await;
    }
    let warnings = match provider {
        AgentProvider::Native(kind) => request::apply_cache(kind, &system, &mut wire.body),
        AgentProvider::Chat(_) => Vec::new(),
    };
    tool_policy.apply(&mut wire.body);
    let stored = stored.map(|(run, _)| run);
    let thread_scope = stored
        .as_ref()
        .map(memory::Run::thread_scope)
        .or_else(|| {
            ephemeral
                .as_ref()
                .map(|(thread, resource)| (resource.as_str(), thread.as_str()))
        });
    let scoring = scoring::Selection::new(&input, &judge, thread_scope);
    let thread_guard = thread_scope.map(|(resource, thread)| {
        super::factory_mastra_api_agent_subscribe::begin_thread_run(Some(resource), thread, &run_id)
    });
    let (provider_headers, provider_response) =
        match response_text::send(&http, &wire, &headers).await {
            Ok(response) => response,
            Err(response) => {
                if let Some(guard) = thread_guard {
                    guard.finish("failed");
                }
                return response;
            }
        };
    let has_tool_calls = matches!(provider, AgentProvider::Native(WireKind::OpenAi))
        && responses_tool_loop::has_tool_calls(&provider_response);
    let result = if has_tool_calls && tool_policy == ToolPolicy::Disabled {
        Err(response_text::invalid_response(&headers))
    } else if has_tool_calls {
        let active = request::active_tool_names(&input);
        let registered: Vec<&str> = tools
            .iter()
            .filter_map(|tool| tool.get("name").and_then(Value::as_str))
            .collect();
        tool_run_result(
            &http,
            &wire,
            provider_response,
            &provider_headers,
            model_id,
            &turns,
            &active,
            &registered,
            stored.map(|run| (&storage.pool, run)),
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
                        Some((thread, resource)) => memory::attach_ids(body, &thread, &resource),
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
    if let Some(guard) = thread_guard {
        guard.finish(if result.is_ok() { "completed" } else { "failed" });
    }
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
            .complete(&storage.pool, &auth, identity, &turns, &instructions, &mut body)
            .await;
    }
    native_json(StatusCode::OK, body, &headers)
}

fn provider_status_error(status: u16, headers: &axum::http::HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_GATEWAY,
        json!({"error":format!("Model provider returned HTTP {status}")}),
        headers,
    )
}

fn provider_transport_error(
    error: &factory_turn::FactoryError,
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
    memory: Option<(&sqlx::PgPool, memory::Run)>,
    headers: &HeaderMap,
    run_id: &str,
) -> Result<Value, Response> {
    let mut steps = match responses_tool_loop::run_classified(
        |request| async move {
            let reply = http.send_raw(&request).await?;
            if !(200..300).contains(&reply.status) {
                return Err(factory_turn::FactoryError::new(format!(
                    "provider answered {} during a tool step",
                    reply.status
                )));
            }
            let body = serde_json::from_slice(&reply.body).map_err(|_| {
                factory_turn::FactoryError::new("Invalid response from model provider")
            })?;
            Ok((body, completion::provider_headers(&reply.headers)))
        },
        wire,
        (first, completion::provider_headers(response_headers)),
        &|name| {
            if !registered.contains(&name) {
                return Ok(None);
            }
            super::factory_mastra_api_agents::listing(name)
                .map(Some)
                .ok_or_else(|| {
                    factory_turn::FactoryError::new("No recorded handler for this registered tool")
                })
        },
        active,
    )
    .await
    {
        Ok(steps) => steps,
        Err(responses_tool_loop::Error::Resolve(_)) => return Err(unavailable(headers)),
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
    match memory {
        Some((pool, run)) => run.complete_tools(pool, user_at, &ctx, body, headers).await,
        None => Ok(body),
    }
}

fn parse_path(path: &str) -> Option<(&str, &str, stream::Framing)> {
    let rest = path.strip_prefix("/api/agents/")?;
    let (agent_id, action) = rest.split_once('/')?;
    if agent_id.contains('/') {
        return None;
    }
    match action {
        "generate/vnext" => Some((agent_id, "generate", stream::Framing::Sse)),
        "stream/vnext" => Some((agent_id, "stream", stream::Framing::RecordSeparator)),
        _ => (!action.contains('/')).then_some((agent_id, action, stream::Framing::Sse)),
    }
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
        super::factory_mastra_model_dispatch::missing_models_dev_api_key(provider, model)?;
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
mod tool_failure_tests {
    use axum::{Json, Router, body::to_bytes, http::StatusCode, routing::post};
    use serde_json::{Value, json};
    use tokio::sync::oneshot;

    use super::{HeaderMap, RigHttp, STABLE_UUID, WireRequest, tool_run_result};

    fn call(name: &str) -> Value {
        json!({"output":[{"type":"function_call","id":"fc_1","call_id":"call_1","name":name,"arguments":"{}"}]})
    }

    fn wire() -> WireRequest {
        WireRequest {
            path: "/v1/responses".into(),
            headers: [("content-type".into(), "application/json".into())].into(),
            body: json!({"model":"gpt-4o-mini","input":[{"role":"user","content":"hi"}]}),
        }
    }

    #[tokio::test]
    async fn continuation_provider_failure_is_not_reported_as_an_unported_route() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (sent, received) = oneshot::channel();
        let sent = std::sync::Arc::new(std::sync::Mutex::new(Some(sent)));
        let app = Router::new().route(
            "/v1/responses",
            post(move |Json(body): Json<Value>| {
                let sent = sent.clone();
                async move {
                    if let Some(sent) = sent.lock().unwrap().take() {
                        let _ = sent.send(body);
                    }
                    (StatusCode::SERVICE_UNAVAILABLE, "unavailable")
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let response = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            tool_run_result(
                &RigHttp::new(format!("http://{addr}")).unwrap(),
                &wire(),
                call("list-available-tools"),
                &HeaderMap::new(),
                "openai/gpt-4o-mini",
                &[],
                &["list-available-tools"],
                &["list-available-tools"],
                None,
                &HeaderMap::new(),
                STABLE_UUID,
            ),
        )
        .await
        .expect("provider continuation completes")
        .expect_err("provider continuation fails");
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        let body = to_bytes(response.into_body(), 1024).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({"error":"Model provider request failed"})
        );
        let sent = tokio::time::timeout(std::time::Duration::from_secs(5), received)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(sent["input"][2]["type"], "function_call_output");
        assert_eq!(sent["input"][2]["call_id"], "call_1");
        server.abort();
        let _ = server.await;
    }

    #[tokio::test]
    async fn rig_loopback_continuation_preserves_call_result_pairs() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (sent, received) = oneshot::channel();
        let sent = std::sync::Arc::new(std::sync::Mutex::new(Some(sent)));
        let app = Router::new().route(
            "/v1/responses",
            post(move |Json(body): Json<Value>| {
                let sent = sent.clone();
                async move {
                    if let Some(sent) = sent.lock().unwrap().take() {
                        let _ = sent.send(body);
                    }
                    Json(json!({"id":"resp_final","output":[]}))
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let response = tool_run_result(
            &RigHttp::new(format!("http://{addr}")).unwrap(),
            &wire(),
            json!({"output":[
                {"type":"function_call","id":"fc_1","call_id":"call_1","name":"list-available-agents","arguments":"{}"},
                {"type":"function_call","id":"fc_2","call_id":"call_2","name":"list-available-tools","arguments":"{}"}
            ]}),
            &HeaderMap::new(),
            "gpt-4o-mini",
            &[],
            &["list-available-agents", "list-available-tools"],
            &["list-available-agents", "list-available-tools"],
            None,
            &HeaderMap::new(),
            STABLE_UUID,
        )
        .await;
        assert!(response.is_ok(), "{response:?}");
        let sent = tokio::time::timeout(std::time::Duration::from_secs(5), received)
            .await
            .unwrap()
            .unwrap();
        let input = sent["input"].as_array().unwrap();
        assert_eq!(input.len(), 5);
        assert_eq!(input[1]["type"], "function_call");
        assert_eq!(input[1]["call_id"], "call_1");
        assert_eq!(input[2]["type"], "function_call_output");
        assert_eq!(input[2]["call_id"], "call_1");
        assert_eq!(input[3]["type"], "function_call");
        assert_eq!(input[3]["call_id"], "call_2");
        assert_eq!(input[4]["type"], "function_call_output");
        assert_eq!(input[4]["call_id"], "call_2");
        server.abort();
        let _ = server.await;
    }

    #[tokio::test]
    async fn missing_registered_tool_handler_remains_an_explicit_fallback() {
        let response = tool_run_result(
            &RigHttp::new("http://127.0.0.1:1").unwrap(),
            &wire(),
            call("unimplemented-tool"),
            &HeaderMap::new(),
            "openai/gpt-4o-mini",
            &[],
            &["unimplemented-tool"],
            &["unimplemented-tool"],
            None,
            &HeaderMap::new(),
            STABLE_UUID,
        )
        .await
        .expect_err("missing handler is unavailable");
        assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
        let body = to_bytes(response.into_body(), 1024).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap(),
            json!({"error":"native_route_unavailable"})
        );
    }
}

#[cfg(test)]
#[path = "factory-mastra-api-agent-generate/anthropic_listing_tests.rs"]
mod anthropic_listing_tests;

#[cfg(test)]
#[path = "factory-mastra-api-agent-generate/run_id_tests.rs"]
mod run_id_tests;

#[cfg(test)]
#[path = "factory-mastra-api-agent-generate/run_id_front_door_tests.rs"]
mod run_id_front_door_tests;

#[cfg(test)]
#[path = "factory-mastra-api-agent-generate/stored_agent_tests.rs"]
mod stored_agent_tests;
