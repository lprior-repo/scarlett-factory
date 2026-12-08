//! Narrow native implementation of explicit-model agent generate/stream requests.

#![forbid(unsafe_code)]

use axum::body::{HttpBody, to_bytes};
<<<<<<< HEAD
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use serde_json::{Value, json};

use super::{Original, local_mutation_request, native_json, native_raw_json, original};

=======

use axum::extract::{Extension, Request, State};

use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};

use axum::response::{IntoResponse, Response};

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
#[path = "factory-mastra-api-agent-generate/openai_diagnostic.rs"]
mod openai_diagnostic;
#[path = "factory-mastra-api-agent-generate/provider.rs"]
mod provider;
#[path = "factory-mastra-api-agent-generate/request.rs"]
mod request;
#[path = "factory-mastra-api-agent-generate/stream.rs"]
mod stream;
#[path = "factory-mastra-api-agent-generate/tokenx.rs"]
mod tokenx;
#[path = "factory-mastra-api-agent-generate/usage.rs"]
mod usage;

use anthropic::anthropic_generate_body;
use code_agent::code_agent_stream_error;
use completion::invalid_request;
use memory::Memory;
use openai::generate_result;
pub(super) use openai::output_text;
pub(super) use provider::post_responses;
use provider::{Provider, provider_http};
use request::{Turns, active_tools_are_inert, parse_turns, provider_request};
use usage::js_numbers;

>>>>>>> 1210e2ef (Port Rig agent generation with scoped Mastra memory)
const BODY_LIMIT: usize = 4 * 1024 * 1024;
const STABLE_UUID: &str = "00000000-0000-4000-8000-000000000000";

<<<<<<< HEAD
pub(super) async fn handle(State(original): State<Original>, request: Request) -> Response {
=======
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
>>>>>>> 1210e2ef (Port Rig agent generation with scoped Mastra memory)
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
        if path
            .strip_prefix("/api/agents/")
            .is_some_and(|rest| rest.matches('/').count() > 1)
        {
            return plain_not_found(&headers);
        }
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
    // Code SDK processors derive prompts and memory from per-request session context.
    if agent_id == "code-agent" {
        return original::proxy(State(original), request).await;
    }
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
    let Ok(input) = serde_json::from_slice::<Value>(&bytes) else {
        return invalid_request(&headers, "messages", "Invalid input");
    };
    let Some(messages) = input.get("messages").and_then(Value::as_array) else {
        return invalid_request(&headers, "messages", "Invalid input");
    };
    if messages.is_empty()
        || messages.iter().any(|message| {
            message.get("role").and_then(Value::as_str).is_none()
                || message.get("content").and_then(Value::as_str).is_none()
        })
    {
        return invalid_request(&headers, "messages", "Invalid input");
    }
    if !input
        .get("activeTools")
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty)
    {
        return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await;
    }
    let Some(model) = input.get("model").and_then(Value::as_str) else {
        return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await;
    };
    let Some((provider, model_id)) = model.split_once('/') else {
        return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await;
    };
    if provider != "openai" || model_id.is_empty() {
        return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await;
    }
    let Some(instructions) = input
        .get("instructions")
        .and_then(Value::as_str)
        .or_else(|| agent.get("instructions").and_then(Value::as_str))
    else {
        return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await;
    };
    let mut provider_input =
        Vec::with_capacity(messages.len() + usize::from(!instructions.is_empty()));
    if !instructions.is_empty() {
        provider_input.push(json!({"role":"system","content":instructions}));
    }
    for message in messages {
        let role = message["role"].as_str().unwrap_or_default();
        let content = message["content"].as_str().unwrap_or_default();
        provider_input.push(json!({
            "role":role,
            "content":[{"type":"input_text","text":content}]
        }));
    }
    let mut provider_body = json!({"input":provider_input,"model":model_id});
    let is_stream = action == "stream";
    if is_stream {
        provider_body["stream"] = Value::Bool(true);
    }
    let Some(result) = post_responses(&provider_body).await else {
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
            eprintln!("Native model provider error: {error}");
            return native_json(
                StatusCode::BAD_GATEWAY,
                json!({"error":"Model provider request failed"}),
                &headers,
            );
        }
    };
<<<<<<< HEAD
    let provider_headers = response.headers().clone();
    let raw = match response.bytes().await {
        Ok(raw) => raw,
        Err(error) => {
            eprintln!("Native model provider response error: {error}");
            return native_json(
                StatusCode::BAD_GATEWAY,
                json!({"error":"Model provider response failed"}),
                &headers,
            );
        }
    };
    let provider_response = if is_stream {
        match stream_response(&raw) {
            Some(response) => response,
=======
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
>>>>>>> 1210e2ef (Port Rig agent generation with scoped Mastra memory)
            None => {
                return native_json(
                    StatusCode::BAD_GATEWAY,
                    json!({"error":"Invalid streaming response from model provider"}),
                    &headers,
                );
            }
        }
    } else {
        match serde_json::from_slice::<Value>(&raw) {
            Ok(response) => response,
            Err(_) => {
                return native_json(
                    StatusCode::BAD_GATEWAY,
                    json!({"error":"Invalid response from model provider"}),
                    &headers,
                );
            }
        }
    };
<<<<<<< HEAD
    if is_stream {
        stream_result(
            agent_id,
=======
    let agent_instructions = agent.get("instructions").and_then(Value::as_str);
    let instructions = match input.get("instructions") {
        None | Some(Value::Null | Value::Bool(false)) => agent_instructions,
        Some(Value::String(text)) if text.is_empty() => agent_instructions,
        Some(Value::Number(number)) if number.as_f64() == Some(0.0) => agent_instructions,
        Some(Value::String(text)) => Some(text.as_str()),
        Some(Value::Bool(true)) => return invalid_instruction("true", &headers),
        Some(Value::Number(number)) => {
            let mut buffer = ryu_js::Buffer::new();
            return invalid_instruction(
                buffer.format(number.as_f64().unwrap_or_default()),
                &headers,
            );
        }
        Some(_) => None,
    };
    let Some(instructions) = instructions else {
        return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await;
    };
    let is_stream = action == "stream";
    let memory = if input.get("memory").is_some() {
        if is_stream {
            return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await;
        }
        let call = memory::Call {
            provider,
            agent_id,
            model_id,
            instructions,
            stream: is_stream,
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
    if agent_id == "code-agent" && memory.is_none() {
        if action == "stream" {
            if turns.is_empty()
                || turns
                    .iter()
                    .any(|turn| !matches!(turn.role, "user" | "assistant"))
            {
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
    if memory.is_none() && matches!(provider, Provider::Anthropic) && instructions.is_empty() {
        return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await;
    }
    let request_wire = || provider_request(provider, model_id, instructions, &turns, is_stream);
    let (wire, stored, ephemeral) = match memory {
        Some(Memory::Stored { run, wire }) => (Ok(wire), Some(run), None),
        Some(Memory::Ephemeral { thread, resource }) => {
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
    let http = match provider_http(provider, &mut wire) {
        None => return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await,
        Some(Ok(http)) => http,
        Some(Err(error)) => return provider_transport_error(&error, &headers),
    };
    if is_stream {
        let memory = match stored {
            Some(run) => match memory::StreamTurn::start(&storage.pool, run).await {
                Ok(turn) => Some(turn),
                Err(error) => {
                    tracing::warn!(%error, "native agent stream memory preparation failed");
                    return memory::storage_failure(&headers);
                }
            },
            None => None,
        };
        return match http.send_stream(&wire).await {
            Ok(response) if (200..300).contains(&response.status) => {
                stream::relay(stream::RelayInput {
                    provider,
                    upstream: response,
                    agent_id,
                    model_id,
                    turns: &turns,
                    headers: &headers,
                    retry: matches!(provider, Provider::OpenAi).then_some((http, wire)),
                    memory,
                })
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
    if let Some(run) = stored {
        return memory::complete(
            &storage.pool,
            run,
            &wire.body,
            &provider_response,
            &provider_headers,
            &headers,
        )
        .await;
    }
    match provider {
        Provider::OpenAi => generate_result(
>>>>>>> 1210e2ef (Port Rig agent generation with scoped Mastra memory)
            model_id,
            &provider_body,
            &provider_response,
            &provider_headers,
            &headers,
<<<<<<< HEAD
        )
    } else {
        generate_result(
            model_id,
            &provider_body,
            &provider_response,
            &provider_headers,
            &headers,
        )
=======
        ),
        Provider::Anthropic => {
            let mut body = anthropic_generate_body(
                model_id,
                &wire.body,
                &turns,
                &provider_response,
                &provider_headers,
            );
            if let Some((thread, resource)) = ephemeral {
                body = memory::attach_ids(body, &thread, &resource);
            }
            native_json(StatusCode::OK, body, &headers)
        }
>>>>>>> 1210e2ef (Port Rig agent generation with scoped Mastra memory)
    }
}

fn parse_path(path: &str) -> Option<(&str, &str)> {
    let rest = path.strip_prefix("/api/agents/")?;
    let (agent_id, action) = rest.split_once('/')?;
    (agent_id.find('/').is_none() && action.find('/').is_none()).then_some((agent_id, action))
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

fn invalid_instruction(value: &str, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":format!("Cannot use 'in' operator to search for 'content' in {value}")}),
        headers,
    )
}

async fn proxy_with_body(
    original: Original,
    parts: axum::http::request::Parts,
    body: axum::body::Body,
) -> Response {
    original::proxy(State(original), Request::from_parts(parts, body)).await
}

pub(super) async fn post_responses(
    provider_body: &Value,
) -> Option<reqwest::Result<reqwest::Response>> {
    let base_url = std::env::var("OPENAI_BASE_URL").unwrap_or_default();
    let provider_url = provider_url(&base_url)?;
    let api_key = std::env::var("OPENAI_API_KEY").unwrap_or_default();
    Some(
        reqwest::Client::new()
            .post(provider_url)
            .bearer_auth(api_key)
            .header(header::CONTENT_TYPE, "application/json")
            .body(serde_json::to_vec(provider_body).unwrap_or_default())
            .send()
            .await,
    )
}

fn provider_url(base: &str) -> Option<String> {
    let url = reqwest::Url::parse(base).ok()?;
    let host = url.host_str()?;
    if !url.scheme().eq_ignore_ascii_case("http") || !matches!(host, "127.0.0.1" | "::1") {
        return None;
    }
    Some(format!("{}/responses", base.trim_end_matches('/')))
}

fn invalid_request(headers: &HeaderMap, field: &str, message: &str) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":[{"field":field,"message":message}]}),
        headers,
    )
}

fn stream_response(bytes: &[u8]) -> Option<Value> {
    std::str::from_utf8(bytes)
        .ok()?
        .split("\n\n")
        .filter_map(|frame| frame.lines().find_map(|line| line.strip_prefix("data: ")))
        .filter(|data| *data != "[DONE]")
        .filter_map(|data| serde_json::from_str::<Value>(data).ok())
        .find(|event| event["type"] == "response.completed")
        .and_then(|event| event.get("response").cloned())
}

fn usage(response: &Value) -> Value {
    let input = response["usage"]["input_tokens"].as_u64().unwrap_or(0);
    let output = response["usage"]["output_tokens"].as_u64().unwrap_or(0);
    let total = response["usage"]["total_tokens"]
        .as_u64()
        .unwrap_or(input + output);
    json!({
        "inputTokens":input,
        "outputTokens":output,
        "totalTokens":total,
        "reasoningTokens":0,
        "cachedInputTokens":0,
        "raw":{
            "inputTokens":{"total":input,"noCache":input,"cacheRead":0},
            "outputTokens":{"total":output,"text":output,"reasoning":0},
            "raw":{"input_tokens":input,"output_tokens":output,"total_tokens":total}
        }
    })
}

pub(super) fn output_text(response: &Value) -> Option<&str> {
    response["output"].as_array()?.iter().find_map(|item| {
        item["content"].as_array()?.iter().find_map(|part| {
            (part["type"] == "output_text")
                .then(|| part["text"].as_str())
                .flatten()
        })
    })
}

fn provider_headers(headers: &HeaderMap) -> Value {
    let mut pairs = headers
        .iter()
        .filter_map(|(key, value)| {
            value
                .to_str()
                .ok()
                .map(|value| (key.as_str().to_owned(), value.to_owned()))
        })
        .collect::<Vec<_>>();
    pairs.sort_by(|left, right| left.0.cmp(&right.0));
    let mut values = serde_json::Map::new();
    for (key, value) in pairs {
        values.insert(key, Value::String(value));
    }
    Value::Object(values)
}

fn generate_result(
    model_id: &str,
    request: &Value,
    provider_response: &Value,
    response_headers: &HeaderMap,
    headers: &HeaderMap,
) -> Response {
    let text = output_text(provider_response).unwrap_or_default();
    let response_id = provider_response["id"].as_str().unwrap_or_default();
    let item_id = provider_response["output"][0]["id"]
        .as_str()
        .unwrap_or_default();
    let user_text = last_user_text(request);
    let timestamp = chrono::Utc::now().timestamp_millis();
    let created_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let usage = usage(provider_response);
    let model_meta = json!({"modelId":model_id,"modelVersion":"v2","modelProvider":"openai"});
    let provider_meta = json!({"openai":{"responseId":response_id}});
    let request_data = json!({"body":request});
    let response_data = json!({
        "id":response_id,
        "modelId":model_id,
        "modelMetadata":model_meta,
        "timestamp":created_at,
        "headers":provider_headers(response_headers),
        "body":provider_response,
        "messages":[{"role":"assistant","content":[{"type":"text","text":text,"providerOptions":{"openai":{"itemId":item_id},"mastra":{"createdAt":timestamp}}}]}],
        "uiMessages":[{"id":STABLE_UUID,"role":"assistant","metadata":{"modelId":model_id,"provider":"openai","createdAt":timestamp},"parts":[{"type":"text","text":text,"providerMetadata":{"openai":{"itemId":item_id},"mastra":{"createdAt":timestamp}}}]}],
        "dbMessages":[{"id":STABLE_UUID,"role":"assistant","content":{"format":2,"parts":[{"type":"text","text":text,"providerMetadata":{"openai":{"itemId":item_id}},"createdAt":timestamp}],"content":text,"metadata":{"modelId":model_id,"provider":"openai"}},"createdAt":created_at}]
    });
    let message_user = json!({
        "id":STABLE_UUID,
        "role":"user",
        "createdAt":timestamp - 1,
        "content":{"format":2,"parts":[{"type":"text","text":user_text,"createdAt":timestamp - 1}],"content":user_text}
    });
    let message_assistant = json!({
        "id":STABLE_UUID,
        "role":"assistant",
        "createdAt":timestamp,
        "content":{"format":2,"parts":[{"type":"text","text":text,"providerMetadata":{"openai":{"itemId":item_id}},"createdAt":timestamp}],"content":text,"metadata":{"modelId":model_id,"provider":"openai"}}
    });
    let step = json!({
        "stepType":"initial",
        "content":[{"type":"text","text":text,"providerOptions":{"openai":{"itemId":item_id},"mastra":{"createdAt":timestamp}}}],
        "dynamicToolCalls":[],"dynamicToolResults":[],"files":[],"finishReason":"stop",
        "providerMetadata":provider_meta,"reasoning":[],"reasoningText":"","sources":[],
        "staticToolCalls":[],"staticToolResults":[],"text":text,"toolCalls":[],"toolResults":[],
        "usage":usage,"warnings":[],"request":request_data,"response":response_data
    });
    let body = json!({
        "files":[],"finishReason":"stop","messages":[message_user,message_assistant],
        "providerMetadata":provider_meta,"reasoning":[],"rememberedMessages":[],
        "request":request_data,"response":response_data,"runId":STABLE_UUID,"sources":[],
        "steps":[step],"text":text,"toolCalls":[],"toolResults":[],"totalUsage":usage,
        "usedFallbackValue":false,"usage":usage,"warnings":[]
    });
    native_json(StatusCode::OK, body, headers)
}
fn last_user_text(request: &Value) -> &str {
    request["input"]
        .as_array()
        .and_then(|messages| {
            messages
                .iter()
                .rev()
                .find(|message| message["role"] == "user")
        })
        .and_then(|message| message["content"].as_array())
        .and_then(|content| content.first())
        .and_then(|part| part["text"].as_str())
        .unwrap_or_default()
}

fn stream_result(
    agent_id: &str,
    model_id: &str,
    request: &Value,
    provider_response: &Value,
    response_headers: &HeaderMap,
    headers: &HeaderMap,
) -> Response {
    let text = output_text(provider_response).unwrap_or_default();
    let response_id = provider_response["id"].as_str().unwrap_or_default();
    let item_id = provider_response["output"][0]["id"]
        .as_str()
        .unwrap_or_default();
    let user_text = last_user_text(request);
    let message_id = STABLE_UUID;
    let run_id = STABLE_UUID;
    let timestamp = chrono::Utc::now().timestamp_millis();
    let timestamp_string = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let usage = usage(provider_response);
    let provider_metadata = json!({"openai":{"responseId":response_id}});
    let model_metadata = json!({"modelId":model_id,"modelVersion":"v2","modelProvider":"openai"});
    let headers_metadata = provider_headers(response_headers);
    let content = json!({
        "type":"text",
        "text":text,
        "providerOptions":{"openai":{"itemId":item_id},"mastra":{"createdAt":timestamp}}
    });
    let response_message = json!({"role":"assistant","content":[content.clone()]});
    let response_data = json!({
        "id":response_id,
        "timestamp":timestamp_string,
        "modelId":model_id,
        "headers":headers_metadata,
        "messages":[response_message]
    });
    let output_step = json!({
        "content":[content.clone()],
        "usage":usage,
        "warnings":[],
        "response":response_data,
        "providerMetadata":provider_metadata
    });
    let output = json!({
        "text":text,
        "toolCalls":[],
        "usage":usage,
        "steps":[output_step]
    });
    let user_message = json!({
        "role":"user",
        "content":[{"type":"text","text":user_text,"providerOptions":{"mastra":{"createdAt":timestamp}}}]
    });
    let assistant_message = json!({
        "role":"assistant",
        "content":[content.clone()]
    });
    let all_messages = json!([user_message.clone(), assistant_message.clone()]);
    let messages = json!({
        "all":all_messages,
        "user":[user_message],
        "nonUser":[assistant_message]
    });
    let metadata = json!({
        "providerMetadata":provider_metadata,
        "id":response_id,
        "timestamp":timestamp_string,
        "modelId":model_id,
        "headers":headers_metadata,
        "modelMetadata":model_metadata
    });
    let step_payload = json!({
        "messageId":message_id,
        "stepResult":{"reason":"stop","isContinued":false},
        "metadata":metadata,
        "output":output,
        "messages":messages,
        "processorRetryCount":0
    });
    let mut finish_payload = step_payload.clone();
    finish_payload["stopCause"] = json!("model_finished");
    let mut body = String::new();
    for event in [
        json!({"type":"start","runId":run_id,"from":"AGENT","payload":{"id":agent_id,"messageId":message_id}}),
        json!({"runId":run_id,"from":"AGENT","type":"step-start","payload":{"warnings":[],"messageId":message_id,"startedAt":timestamp,"modelId":model_id,"provider":"openai","request":{}}}),
        json!({"type":"text-start","runId":run_id,"from":"AGENT","payload":{"id":item_id,"providerMetadata":{"openai":{"itemId":item_id}}}}),
        json!({"type":"text-delta","runId":run_id,"from":"AGENT","payload":{"id":item_id,"text":text}}),
        json!({"type":"text-end","runId":run_id,"from":"AGENT","payload":{"type":"text-end","id":item_id,"providerMetadata":{"openai":{"itemId":item_id}}}}),
        json!({"type":"step-finish","runId":run_id,"from":"AGENT","payload":step_payload}),
        json!({"type":"finish","runId":run_id,"from":"AGENT","payload":finish_payload}),
    ] {
        body.push_str("data: ");
        body.push_str(&serde_json::to_string(&event).unwrap_or_default());
        body.push_str("\n\n");
    }
    body.push_str("data: [DONE]\n\n");
    let mut response = native_raw_json(StatusCode::OK, body, headers);
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    response
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_only_completed_responses_stream_event() {
        let body = b"event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_test\"}}\n\ndata: [DONE]\n\n";
        assert_eq!(stream_response(body), Some(json!({"id":"resp_test"})));
    }

    #[test]
    fn rejects_non_loopback_provider_url() {
        assert_eq!(provider_url("https://api.openai.com/v1"), None);
    }
}
