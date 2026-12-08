//! Narrow native implementation of explicit-model agent generate/stream requests.

#![forbid(unsafe_code)]

use axum::body::{HttpBody, to_bytes};

use axum::extract::{Extension, Request, State};

use axum::http::{Method, StatusCode};

use axum::response::Response;

use serde_json::{Value, json};

use mastra_contracts::v8_json_diagnostic::json_parse_error;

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

use anthropic::{anthropic_generate_result, anthropic_stream_response, anthropic_stream_result};
use code_agent::code_agent_stream_error;
use completion::invalid_request;
pub(super) use openai::output_text;
use openai::{generate_result, stream_response, stream_result};
pub(super) use provider::post_responses;
use provider::{Provider, post_provider};
use request::{Turns, active_tools_are_inert, parse_turns, provider_request};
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
        return original::proxy(State(original), request).await;
    };
    let Some(agent) = super::factory_mastra_api_agents::registry()
        .get("agents")
        .and_then(|agents| agents.get(agent_id))
        .cloned()
    else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":format!("Agent with id {agent_id} not found")}),
            &headers,
        );
    };
    if !matches!(action, "generate" | "stream") || request.method() != Method::POST {
        return original::proxy(State(original), request).await;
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
            let text = String::from_utf8_lossy(&bytes);
            let message = json_parse_error(&text).unwrap_or_else(|| error.to_string());
            return invalid_request(&headers, "body", &message);
        }
    };
    let turns = match parse_turns(&input) {
        Turns::Native(turns) => turns,
        Turns::Invalid => return invalid_request(&headers, "messages", "Invalid input"),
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
            return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await;
        }
    };
    let instructions = match input.get("instructions") {
        None => agent.get("instructions").and_then(Value::as_str),
        Some(Value::String(text)) if text.is_empty() => {
            agent.get("instructions").and_then(Value::as_str)
        }
        Some(Value::String(text)) => Some(text.as_str()),
        Some(Value::Number(number)) if number.is_i64() => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":format!(
                    "Cannot use 'in' operator to search for 'content' in {number}"
                )}),
                &headers,
            );
        }
        Some(_) => None,
    };
    let Some(instructions) = instructions else {
        return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await;
    };
    let memory_run = if input.get("memory").is_some() {
        if action != "generate" || matches!(provider, Provider::Anthropic) {
            return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await;
        }
        match memory::prepare(&storage.pool, &input, instructions, &turns, &headers).await {
            Ok(Some(run)) => Some(run),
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
            if turns.len() != 1 || turns[0].role != "user" {
                return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await;
            }
            return code_agent_stream_error(turns[0].text, &headers);
        }
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":CODE_AGENT_PROCESSOR_ERROR}),
            &headers,
        );
    }
    let is_stream = action == "stream";
    if matches!(provider, Provider::Anthropic) && instructions.is_empty() {
        return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await;
    }
    let built = match &memory_run {
        Some(run) => Ok(provider::openai_responses_wire(
            json!({"input":run.provider_input(),"model":model_id}),
        )),
        None => provider_request(provider, model_id, instructions, &turns, is_stream),
    };
    let mut wire = match built {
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
    let response = match post_provider(provider, &mut wire).await {
        None => return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await,
        Some(Ok(response)) if (200..300).contains(&response.status) => response,
        Some(Ok(response)) => {
            return native_json(
                StatusCode::BAD_GATEWAY,
                json!({"error":format!("Model provider returned HTTP {}", response.status)}),
                &headers,
            );
        }
        Some(Err(error)) => {
            tracing::warn!(%error, "native model provider request failed");
            return native_json(
                StatusCode::BAD_GATEWAY,
                json!({"error":"Model provider request failed"}),
                &headers,
            );
        }
    };
    let provider_headers = response.headers;
    let raw = response.body;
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
    if let Some(run) = memory_run {
        return memory::complete(
            &storage.pool,
            run,
            model_id,
            &wire.body,
            &provider_response,
            &provider_headers,
            &headers,
        )
        .await;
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
            &wire.body,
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
        (Provider::Anthropic, false) => anthropic_generate_result(
            model_id,
            &wire.body,
            &turns,
            &provider_response,
            &provider_headers,
            &headers,
        ),
    }
}

fn parse_path(path: &str) -> Option<(&str, &str)> {
    let rest = path.strip_prefix("/api/agents/")?;
    let (agent_id, action) = rest.split_once('/')?;
    (agent_id.find('/').is_none() && action.find('/').is_none()).then_some((agent_id, action))
}

async fn proxy_with_body(
    original: Original,
    parts: axum::http::request::Parts,
    body: axum::body::Body,
) -> Response {
    original::proxy(State(original), Request::from_parts(parts, body)).await
}
