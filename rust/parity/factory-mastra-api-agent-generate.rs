//! Narrow native implementation of explicit-model agent generate/stream requests.

#![forbid(unsafe_code)]

use axum::body::{HttpBody, to_bytes};

use axum::extract::{Extension, Request, State};

use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};

use axum::response::{IntoResponse, Response};

use serde_json::{Value, json};

use super::factory_mastra_api_builder::json_parse_message;

use super::{
    Original, ProjectReads, local_mutation_request, native_json, native_raw_json, original,
};

#[path = "factory-mastra-api-agent-generate/anthropic.rs"]
mod anthropic;
#[path = "factory-mastra-api-agent-generate/code_agent.rs"]
mod code_agent;
#[path = "factory-mastra-api-agent-generate/completion.rs"]
mod completion;
#[path = "factory-mastra-api-agent-generate/memory.rs"]
mod memory;
#[path = "factory-mastra-api-agent-generate/openai.rs"]
mod openai;
#[path = "factory-mastra-api-agent-generate/provider.rs"]
mod provider;
#[path = "factory-mastra-api-agent-generate/request.rs"]
mod request;
#[path = "factory-mastra-api-agent-generate/tokenx.rs"]
mod tokenx;
#[path = "factory-mastra-api-agent-generate/usage.rs"]
mod usage;

use anthropic::{
    anthropic_generate_body, anthropic_request, anthropic_stream_response, anthropic_stream_result,
};
use code_agent::code_agent_stream_error;
use completion::invalid_request;
use memory::Memory;
pub(super) use openai::output_text;
use openai::{generate_body, generate_result, stream_response, stream_result};
pub(super) use provider::post_responses;
use provider::{Provider, post_provider};
use request::{Turns, active_tools_are_inert, parse_turns, provider_message};
use usage::js_numbers;

const BODY_LIMIT: usize = 4 * 1024 * 1024;

const STABLE_UUID: &str = "00000000-0000-4000-8000-000000000000";

const NO_MODEL_ERROR: &str = "No model available: this run started without a controller session context, so no model selection could be resolved.";

const CODE_AGENT_PROCESSOR_ERROR: &str = "Processor workflow code-agent-output-processor failed with status: failed — ObservationalMemory (scope: 'thread') requires a threadId, but none was found in RequestContext or MessageList. Ensure the agent is configured with Memory and a valid threadId is provided.; step processor:observational-memory: ObservationalMemory (scope: 'thread') requires a threadId, but none was found in RequestContext or MessageList. Ensure the agent is configured with Memory and a valid threadId is provided.";

/// Output cap for Claude ids outside `@mastra/core`'s capability table.
const ANTHROPIC_FALLBACK_MAX_OUTPUT_TOKENS: u64 = 128_000;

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

/// JavaScript `Number#toString` for the doubles the shipped app puts in error text.
fn js_number_text(value: f64) -> String {
    if value.abs() >= 1e21 || (value != 0.0 && value.abs() < 1e-6) {
        let text = format!("{value:e}");
        return match text.split_once('e') {
            Some((mantissa, exponent)) if !exponent.starts_with('-') => {
                format!("{mantissa}e+{exponent}")
            }
            _ => text,
        };
    }
    format!("{value}")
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
    let Some((agent_id, action)) = parse_path(&path) else {
        if is_extra_segment(&path) {
            return plain_not_found(&headers);
        }
        return original::proxy(State(original), request).await;
    };
    let Some(agent) = super::factory_mastra_api_agents::registry().and_then(|registry| {
        registry
            .get("agents")
            .and_then(|agents| agents.get(agent_id))
            .cloned()
    }) else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":format!("Agent with id {agent_id} not found")}),
            &headers,
        );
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
    let input = match serde_json::from_slice::<Value>(&bytes) {
        Ok(input) => input,
        Err(error) => {
            let message = json_parse_message(&bytes, &error);
            return invalid_request(&headers, "body", &message);
        }
    };
    let turns = match parse_turns(&input) {
        Turns::Native(turns) => turns,
        Turns::Invalid => return invalid_request(&headers, "messages", "Invalid input"),
        Turns::MissingMessages => {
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
        Turns::Proxy => {
            return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await;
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
    if !active_tools_are_inert(&input, &agent) {
        return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await;
    }
    let model = match input.get("model") {
        None => "",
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
    let provider = match provider {
        "openai" => Provider::OpenAi,
        "anthropic" => Provider::Anthropic,
        _ => {
            if let Some((status, error)) =
                super::factory_mastra_model_dispatch::missing_models_dev_api_key(provider, model)
            {
                return native_json(status, json!({"error":error}), &headers);
            }
            if let Some((status, error)) =
                super::factory_mastra_model_dispatch::unknown_provider_error(provider, model)
            {
                return native_json(status, json!({"error":error}), &headers);
            }
            return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await;
        }
    };
    let agent_instructions = agent.get("instructions").and_then(Value::as_str);
    let instructions = match input.get("instructions") {
        None | Some(Value::Null | Value::Bool(false)) => agent_instructions,
        Some(Value::String(text)) if text.is_empty() => agent_instructions,
        Some(Value::Number(number)) if number.as_f64() == Some(0.0) => agent_instructions,
        Some(Value::String(text)) => Some(text.as_str()),
        Some(Value::Array(items)) => match items.as_slice() {
            [Value::String(text)] if !text.is_empty() => Some(text.as_str()),
            _ => {
                return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await;
            }
        },
        Some(Value::Object(object))
            if object.len() == 1 && object.get("text").is_some_and(Value::is_string) =>
        {
            let message = serde_json::to_string_pretty(object).unwrap_or_default();
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":format!(
                    "Expected role \"system\" but saw undefined for message {message}"
                )}),
                &headers,
            );
        }
        Some(Value::Bool(true)) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Cannot use 'in' operator to search for 'content' in true"}),
                &headers,
            );
        }
        Some(Value::Number(number)) => {
            let text = js_number_text(number.as_f64().unwrap_or_default());
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":format!(
                    "Cannot use 'in' operator to search for 'content' in {text}"
                )}),
                &headers,
            );
        }
        Some(_) => None,
    };
    let Some(instructions) = instructions else {
        return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await;
    };
    let mut memory_run = if input.get("memory").is_some() {
        if action != "generate" {
            return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await;
        }
        if turns.iter().any(|turn| turn.parts.len() != 1) {
            return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await;
        }
        let call = memory::Call {
            provider,
            agent_id,
            model_id,
            instructions,
        };
        match memory::prepare(&storage.pool, &input, &call, &turns, &headers).await {
            Ok(Some(memory)) => Some(memory),
            Ok(None) => {
                return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await;
            }
            Err(response) => return response,
        }
    } else {
        None
    };
    if agent_id == "code-agent" && memory_run.is_none() {
        if action == "stream" {
            if turns.iter().any(|turn| {
                !matches!(turn.role, "user" | "assistant" | "system") || turn.parts.len() != 1
            }) {
                return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await;
            }
            return code_agent_stream_error(&turns, &headers);
        }
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":CODE_AGENT_PROCESSOR_ERROR}),
            &headers,
        );
    }
    let mut provider_body = match (&mut memory_run, provider) {
        (Some(Memory::Stored(run)), _) => run.body.take(),
        (Some(Memory::Ephemeral { .. }) | None, Provider::OpenAi) => {
            let mut provider_input = Vec::with_capacity(turns.len() + 1);
            if !instructions.is_empty() {
                provider_input.push(json!({"role":"system","content":instructions}));
            }
            provider_input.extend(turns.iter().filter_map(provider_message));
            json!({"input":provider_input,"model":model_id})
        }
        (Some(Memory::Ephemeral { .. }) | None, Provider::Anthropic) => {
            if instructions.is_empty() || turns.iter().any(|turn| turn.parts.len() != 1) {
                return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await;
            }
            anthropic_request(
                model_id,
                vec![json!({"type":"text","text":instructions})],
                &turns,
            )
        }
    };
    let is_stream = action == "stream";
    if is_stream {
        provider_body["stream"] = Value::Bool(true);
    }
    let Some(result) = post_provider(provider, &provider_body).await else {
        return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await;
    };
    let response = match result {
        Ok(response) if response.status().is_success() => response,
        Ok(response) => {
            return native_json(
                StatusCode::BAD_GATEWAY,
                json!({"error":format!("Model provider returned HTTP {}", response.status().as_u16())}),
                &headers,
            );
        }
        Err(error) => {
            tracing::warn!(%error, "native model provider request failed");
            return native_json(
                StatusCode::BAD_GATEWAY,
                json!({"error":"Model provider request failed"}),
                &headers,
            );
        }
    };
    let provider_headers = response.headers().clone();
    let raw = match response.bytes().await {
        Ok(raw) => raw,
        Err(error) => {
            tracing::warn!(%error, "native model provider response failed");
            return native_json(
                StatusCode::BAD_GATEWAY,
                json!({"error":"Model provider response failed"}),
                &headers,
            );
        }
    };
    let mut provider_response = match (provider, is_stream) {
        (Provider::Anthropic, true) => anthropic_stream_response(&raw),
        (Provider::OpenAi, true) => match stream_response(&raw) {
            Some(response) => response,
            None => {
                return native_json(
                    StatusCode::BAD_GATEWAY,
                    json!({"error":"Invalid streaming response from model provider"}),
                    &headers,
                );
            }
        },
        (_, false) => match serde_json::from_slice::<Value>(&raw) {
            Ok(response) => response,
            Err(_) => {
                return native_json(
                    StatusCode::BAD_GATEWAY,
                    json!({"error":"Invalid response from model provider"}),
                    &headers,
                );
            }
        },
    };
    js_numbers(&mut provider_response);
    match memory_run {
        Some(Memory::Stored(mut run)) => {
            run.body = provider_body;
            return memory::complete(
                &storage.pool,
                run,
                &provider_response,
                &provider_headers,
                &headers,
            )
            .await;
        }
        Some(Memory::Ephemeral { thread, resource }) => {
            let body = match provider {
                Provider::OpenAi => generate_body(
                    model_id,
                    &provider_body,
                    &turns,
                    &provider_response,
                    &provider_headers,
                ),
                Provider::Anthropic => anthropic_generate_body(
                    model_id,
                    &provider_body,
                    &turns,
                    &provider_response,
                    &provider_headers,
                ),
            };
            return native_json(
                StatusCode::OK,
                memory::attach_ids(body, &thread, &resource),
                &headers,
            );
        }
        None => {}
    }
    match (provider, is_stream) {
        (Provider::OpenAi, true) => stream_result(
            agent_id,
            model_id,
            &turns,
            &provider_response,
            &provider_headers,
            &headers,
        ),
        (Provider::OpenAi, false) => generate_result(
            model_id,
            &provider_body,
            &turns,
            &provider_response,
            &provider_headers,
            &headers,
        ),
        (Provider::Anthropic, true) => anthropic_stream_result(
            agent_id,
            model_id,
            &turns,
            &provider_response,
            &provider_headers,
            &headers,
        ),
        (Provider::Anthropic, false) => native_json(
            StatusCode::OK,
            anthropic_generate_body(
                model_id,
                &provider_body,
                &turns,
                &provider_response,
                &provider_headers,
            ),
            &headers,
        ),
    }
}

fn parse_path(path: &str) -> Option<(&str, &str)> {
    let rest = path.strip_prefix("/api/agents/")?;
    let (agent_id, action) = rest.split_once('/')?;
    (agent_id.find('/').is_none() && action.find('/').is_none()).then_some((agent_id, action))
}

fn is_extra_segment(path: &str) -> bool {
    path.strip_prefix("/api/agents/")
        .is_some_and(|rest| rest.matches('/').count() > 1)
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

async fn proxy_with_body(
    original: Original,
    parts: axum::http::request::Parts,
    body: axum::body::Body,
) -> Response {
    original::proxy(State(original), Request::from_parts(parts, body)).await
}
