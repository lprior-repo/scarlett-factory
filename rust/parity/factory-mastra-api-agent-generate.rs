//! Narrow native implementation of explicit-model agent generate/stream requests.

#![forbid(unsafe_code)]

use axum::body::{HttpBody, to_bytes};

use axum::extract::{Request, State};

use axum::http::{HeaderMap, Method, StatusCode};

use axum::response::Response;

use serde_json::{Value, json};

use mastra_contracts::v8_json_diagnostic::json_parse_error;

use super::{Original, local_mutation_request, native_json, native_raw_json, original};

#[path = "factory-mastra-api-agent-generate/anthropic.rs"]
mod anthropic;
#[path = "factory-mastra-api-agent-generate/code_agent.rs"]
mod code_agent;
#[path = "factory-mastra-api-agent-generate/completion.rs"]
mod completion;
#[path = "factory-mastra-api-agent-generate/openai.rs"]
mod openai;
#[path = "factory-mastra-api-agent-generate/provider.rs"]
mod provider;
#[path = "factory-mastra-api-agent-generate/request.rs"]
mod request;
#[path = "factory-mastra-api-agent-generate/stream.rs"]
mod stream;
#[path = "factory-mastra-api-agent-generate/usage.rs"]
mod usage;

use anthropic::anthropic_generate_result;
use code_agent::code_agent_stream_error;
use completion::invalid_request;
use factory_turn::provider::WireRequest;
use factory_turn::responses_tool_loop;
use factory_turn::responses_tool_projection::{Context, project};
use factory_turn::rig_http::RigHttp;
use openai::generate_result;
pub(super) use openai::output_text;
pub(super) use provider::post_responses;
use provider::{Provider, provider_http};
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

pub(super) async fn handle(State(original): State<Original>, request: Request) -> Response {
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
    if input.get("memory").is_some() {
        return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await;
    }
    if agent_id == "code-agent" {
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
    let mut wire = match provider_request(provider, model_id, instructions, &turns, is_stream) {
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
    let http = match provider_http(provider, &mut wire) {
        None => return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await,
        Some(Ok(http)) => http,
        Some(Err(error)) => return provider_transport_error(&error, &headers),
    };
    if is_stream {
        return match http.send_stream(&wire).await {
            Ok(response) if (200..300).contains(&response.status) => {
                stream::relay(
                    provider,
                    (response.headers, response.body),
                    agent_id,
                    model_id,
                    &turns,
                    &headers,
                )
                .await
            }
            Ok(response) => provider_status_error(response.status, &headers),
            Err(error) => provider_transport_error(&error, &headers),
        };
    }
    let response = match http.send_raw(&wire).await {
        Ok(response) if (200..300).contains(&response.status) => response,
        Ok(response) => return provider_status_error(response.status, &headers),
        Err(error) => return provider_transport_error(&error, &headers),
    };
    let provider_headers = response.headers;
    let Ok(mut provider_response) = serde_json::from_slice::<Value>(&response.body) else {
        return native_json(
            StatusCode::BAD_GATEWAY,
            json!({"error":"Invalid response from model provider"}),
            &headers,
        );
    };
    js_numbers(&mut provider_response);
    if matches!(provider, Provider::OpenAi)
        && responses_tool_loop::has_tool_calls(&provider_response)
    {
        let active = active_tool_names(&input);
        return tool_run_result(
            &http,
            &wire,
            provider_response,
            &provider_headers,
            model_id,
            &turns,
            &active,
            &headers,
        )
        .await;
    }
    match provider {
        Provider::OpenAi => generate_result(
            model_id,
            &wire.body,
            &turns,
            &provider_response,
            &provider_headers,
            &headers,
        ),
        Provider::Anthropic => anthropic_generate_result(
            model_id,
            &wire.body,
            &turns,
            &provider_response,
            &provider_headers,
            &headers,
        ),
    }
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

/// The names of an inert `activeTools` array. Inert requires every name to be a
/// string with no native handler, so each call the model makes is answered as
/// unknown, with the active names as the available tools.
fn active_tool_names(input: &Value) -> Vec<&str> {
    input
        .get("activeTools")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

/// The native Responses tool loop of an inert `activeTools` request, projected
/// into the generate body of the original's multi-step run.
#[allow(clippy::too_many_arguments)]
async fn tool_run_result(
    http: &RigHttp,
    wire: &WireRequest,
    first: Value,
    response_headers: &HeaderMap,
    model_id: &str,
    turns: &[request::Turn<'_>],
    active: &[&str],
    headers: &HeaderMap,
) -> Response {
    let mut steps =
        match responses_tool_loop::run(http, wire, first, &|_: &str| false, active).await {
            Ok(steps) => steps,
            Err(error) => return provider_transport_error(&error, headers),
        };
    for step in steps.iter_mut().skip(1) {
        js_numbers(&mut step.response);
    }
    let now = chrono::Utc::now();
    let created_at = now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let response_headers = completion::provider_headers(response_headers);
    let user_text = turns
        .iter()
        .rev()
        .find(|turn| turn.role == "user")
        .map_or("", |turn| turn.text);
    let ctx = Context {
        model_id,
        user_text,
        created_at: &created_at,
        timestamp: now.timestamp_millis(),
        run_id: STABLE_UUID,
        message_id: STABLE_UUID,
        response_headers: &response_headers,
    };
    match project(&steps, &ctx) {
        Ok(body) => native_json(StatusCode::OK, body, headers),
        Err(error) => provider_transport_error(&error, headers),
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
