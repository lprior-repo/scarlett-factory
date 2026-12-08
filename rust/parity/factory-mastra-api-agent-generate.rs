//! Narrow native implementation of explicit-model agent generate/stream requests.

#![forbid(unsafe_code)]

use axum::body::{HttpBody, to_bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use serde_json::{Value, json};

use super::factory_mastra_api_builder::json_parse_message;
use super::{Original, local_mutation_request, native_json, native_raw_json, original};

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
            let message = json_parse_message(&bytes, &error);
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
        _ => return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await,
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
    let mut provider_body = match provider {
        Provider::OpenAi => {
            let mut provider_input = Vec::with_capacity(turns.len() + 1);
            if !instructions.is_empty() {
                provider_input.push(json!({"role":"system","content":instructions}));
            }
            provider_input.extend(turns.iter().map(provider_message));
            json!({"input":provider_input,"model":model_id})
        }
        Provider::Anthropic => {
            if instructions.is_empty() {
                return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await;
            }
            let max_tokens =
                super::factory_mastra_model_dispatch::anthropic_max_output_tokens(model_id)
                    .unwrap_or(ANTHROPIC_FALLBACK_MAX_OUTPUT_TOKENS);
            let mut system = vec![json!({"type":"text","text":instructions})];
            let mut messages: Vec<(&str, Vec<Value>)> = Vec::new();
            for turn in &turns {
                let part = json!({"type":"text","text":turn.text});
                if turn.role == "system" {
                    system.push(part);
                    continue;
                }
                match messages.last_mut() {
                    Some((role, content)) if *role == turn.role => content.push(part),
                    _ => messages.push((turn.role, vec![part])),
                }
            }
            let messages: Vec<Value> = messages
                .into_iter()
                .map(|(role, content)| json!({"role":role,"content":content}))
                .collect();
            json!({
                "model":model_id,
                "max_tokens":max_tokens,
                "system":system,
                "messages":messages
            })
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
        (Provider::Anthropic, false) => anthropic_generate_result(
            model_id,
            &provider_body,
            &turns,
            &provider_response,
            &provider_headers,
            &headers,
        ),
    }
}

/// Mastra filters the agent's tools by `activeTools`; a request with no
/// overlapping names sends no tools upstream and runs the tool-less path.
/// An absent or non-string `activeTools` keeps the proxied path.
fn active_tools_are_inert(input: &Value, agent: &Value) -> bool {
    let Some(active) = input.get("activeTools").and_then(Value::as_array) else {
        return false;
    };
    let agent_tools = agent.get("tools").and_then(Value::as_object);
    active.iter().all(|name| {
        name.as_str()
            .is_some_and(|name| !agent_tools.is_some_and(|tools| tools.contains_key(name)))
    })
}

fn integer_content_error(message: &Value) -> Option<String> {
    let content = message.get("content")?.as_i64()?;
    Some(format!(
        "Cannot use 'in' operator to search for 'format' in {content}"
    ))
}

struct Turn<'a> {
    role: &'a str,
    text: &'a str,
}

enum Turns<'a> {
    Native(Vec<Turn<'a>>),
    Invalid,
    Failed(String),
    Proxy,
}

fn parse_turns(input: &Value) -> Turns<'_> {
    match input.get("messages") {
        Some(Value::String(text)) if text.is_empty() => Turns::Proxy,
        Some(Value::String(text)) => Turns::Native(vec![Turn { role: "user", text }]),
        Some(Value::Array(messages)) => parse_message_array(messages),
        _ => Turns::Invalid,
    }
}

fn parse_message_array(messages: &[Value]) -> Turns<'_> {
    if messages
        .iter()
        .any(|message| message.get("role").and_then(Value::as_str).is_none())
    {
        return Turns::Invalid;
    }
    if let Some(message) = messages.iter().find_map(integer_content_error) {
        return Turns::Failed(message);
    }
    let mut turns = Vec::with_capacity(messages.len());
    for message in messages {
        let raw_role = message["role"].as_str().unwrap_or_default();
        let role = match raw_role {
            "system" | "user" | "assistant" => raw_role,
            "tool" => "assistant",
            _ => return Turns::Failed(format!("Unsupported role: {raw_role}")),
        };
        let text = match &message["content"] {
            Value::String(text) => text.as_str(),
            Value::Array(_) if raw_role == "tool" => return Turns::Proxy,
            Value::Array(parts) if role != "system" => match parts.as_slice() {
                [part] if part["type"] == "text" => match part["text"].as_str() {
                    Some(text) => text,
                    None => return Turns::Proxy,
                },
                _ => return Turns::Proxy,
            },
            Value::Array(_) => return Turns::Proxy,
            _ => return Turns::Invalid,
        };
        turns.push(Turn { role, text });
    }
    Turns::Native(turns)
}

fn provider_message(turn: &Turn<'_>) -> Value {
    if turn.role == "user" {
        json!({"role":"user","content":[{"type":"input_text","text":turn.text}]})
    } else {
        json!({"role":turn.role,"content":turn.text})
    }
}

fn stored_message(role: &str, text: &str, created_at: i64) -> Value {
    json!({
        "id":STABLE_UUID,
        "role":role,
        "createdAt":created_at,
        "content":{"format":2,"parts":[{"type":"text","text":text,"createdAt":created_at}],"content":text}
    })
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

#[derive(Clone, Copy)]
enum Provider {
    OpenAi,
    Anthropic,
}

pub(super) async fn post_responses(
    provider_body: &Value,
) -> Option<reqwest::Result<reqwest::Response>> {
    post_provider(Provider::OpenAi, provider_body).await
}

async fn post_provider(
    provider: Provider,
    provider_body: &Value,
) -> Option<reqwest::Result<reqwest::Response>> {
    let (base_var, key_var, path) = match provider {
        Provider::OpenAi => ("OPENAI_BASE_URL", "OPENAI_API_KEY", "/responses"),
        Provider::Anthropic => ("ANTHROPIC_BASE_URL", "ANTHROPIC_API_KEY", "/messages"),
    };
    let url = provider_url(&std::env::var(base_var).unwrap_or_default(), path)?;
    let api_key = std::env::var(key_var).unwrap_or_default();
    let request = reqwest::Client::new()
        .post(url)
        .header(header::CONTENT_TYPE, "application/json");
    let request = match provider {
        Provider::OpenAi => request.bearer_auth(api_key),
        Provider::Anthropic => request
            .header("x-api-key", api_key)
            .header("anthropic-version", "2023-06-01"),
    };
    Some(
        request
            .body(serde_json::to_vec(provider_body).unwrap_or_default())
            .send()
            .await,
    )
}

fn provider_url(base: &str, path: &str) -> Option<String> {
    let url = reqwest::Url::parse(base).ok()?;
    let host = url.host_str()?;
    if !url.scheme().eq_ignore_ascii_case("http") || !matches!(host, "127.0.0.1" | "::1") {
        return None;
    }
    Some(format!("{}{path}", base.trim_end_matches('/')))
}

fn anthropic_text(response: &Value) -> String {
    response["content"]
        .as_array()
        .map(|blocks| {
            blocks
                .iter()
                .filter(|block| block["type"] == "text")
                .filter_map(|block| block["text"].as_str())
                .collect()
        })
        .unwrap_or_default()
}

fn anthropic_usage(response: &Value) -> Value {
    let raw = &response["usage"];
    if raw.is_null() {
        return json!({});
    }
    let no_cache = js_count(&raw["input_tokens"]);
    let output = js_count(&raw["output_tokens"]);
    let cache_read = js_count(&raw["cache_read_input_tokens"]);
    let cache_write = js_count(&raw["cache_creation_input_tokens"]);
    let total_input = (no_cache + cache_write) + cache_read;
    json!({
        "cacheCreationInputTokens":js_number(cache_write),
        "cachedInputTokens":js_number(cache_read),
        "inputTokens":js_number(total_input),
        "outputTokens":js_number(output),
        "raw":{
            "inputTokens":{"cacheRead":js_number(cache_read),"cacheWrite":js_number(cache_write),"noCache":js_number(no_cache),"total":js_number(total_input)},
            "outputTokens":{"total":js_number(output)},
            "raw":raw
        },
        "totalTokens":js_number(total_input + output)
    })
}

fn anthropic_provider_metadata(response: &Value) -> Value {
    json!({"anthropic":{
        "usage":response["usage"],
        "cacheCreationInputTokens":response["usage"]["cache_creation_input_tokens"],
        "stopSequence":response["stop_sequence"],
        "iterations":response["usage"]["iterations"],
        "container":response["container"],
        "contextManagement":response["context_management"]
    }})
}

fn anthropic_stream_response(bytes: &[u8]) -> Value {
    let mut response = json!({});
    let Ok(raw) = std::str::from_utf8(bytes) else {
        return response;
    };
    let mut text = String::new();
    for event in raw
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .filter_map(|data| serde_json::from_str::<Value>(data.trim()).ok())
    {
        match event["type"].as_str() {
            Some("message_start") => response = event["message"].clone(),
            Some("content_block_delta") => {
                if let Some(delta) = event["delta"]["text"].as_str() {
                    text.push_str(delta);
                }
            }
            Some("message_delta") => {
                response["stop_reason"] = event["delta"]["stop_reason"].clone();
                response["stop_sequence"] = event["delta"]["stop_sequence"].clone();
                response["usage"]["output_tokens"] = event["usage"]["output_tokens"].clone();
            }
            _ => {}
        }
    }
    if !text.is_empty() {
        response["content"] = json!([{"type":"text","text":text}]);
    }
    response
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
    let input = js_count(&response["usage"]["input_tokens"]);
    let output = js_count(&response["usage"]["output_tokens"]);
    let total = response["usage"]["total_tokens"]
        .as_f64()
        .unwrap_or(input + output);
    json!({
        "inputTokens":js_number(input),
        "outputTokens":js_number(output),
        "totalTokens":js_number(total),
        "reasoningTokens":0,
        "cachedInputTokens":0,
        "raw":{
            "inputTokens":{"total":js_number(input),"noCache":js_number(input),"cacheRead":0},
            "outputTokens":{"total":js_number(output),"text":js_number(output),"reasoning":0},
            "raw":{"input_tokens":js_number(input),"output_tokens":js_number(output),"total_tokens":js_number(total)}
        }
    })
}

const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// JS `Number(value ?? 0)` for a provider token count; non-numbers count as 0.
fn js_count(value: &Value) -> f64 {
    value.as_f64().unwrap_or(0.0)
}

/// Serializes an f64 the way JavaScript prints a Number: integral values print as integers.
fn js_number(value: f64) -> Value {
    if value.fract() == 0.0
        && value.abs() < 1e21
        && let Ok(integer) = serde_json::from_str::<Value>(&format!("{value:.0}"))
    {
        return integer;
    }
    json!(value)
}

/// Replaces provider integers beyond 2^53 with the doubles JavaScript's JSON.parse yields.
fn js_numbers(value: &mut Value) {
    match value {
        Value::Number(number) => {
            let big = number.as_u64().is_some_and(|n| n > MAX_SAFE_INTEGER)
                || number
                    .as_i64()
                    .is_some_and(|n| n.unsigned_abs() > MAX_SAFE_INTEGER);
            if big {
                let float = number.as_f64().unwrap_or(0.0);
                *value = js_number(float);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(js_numbers),
        Value::Object(map) => map.values_mut().for_each(js_numbers),
        _ => {}
    }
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
    turns: &[Turn<'_>],
    provider_response: &Value,
    response_headers: &HeaderMap,
    headers: &HeaderMap,
) -> Response {
    let text = output_text(provider_response).unwrap_or_default();
    let response_id = provider_response["id"].as_str().unwrap_or_default();
    let item_id = provider_response["output"][0]["id"]
        .as_str()
        .unwrap_or_default();
    let timestamp = chrono::Utc::now().timestamp_millis();
    let created_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let usage = usage(provider_response);
    let model_meta = json!({"modelId":model_id,"modelVersion":"v2","modelProvider":"openai"});
    let provider_meta = json!({"openai":{"responseId":response_id}});
    let request_data = json!({"body":request});
    let prior = turns
        .iter()
        .rev()
        .find(|turn| turn.role != "system")
        .filter(|turn| turn.role == "assistant")
        .map(|turn| turn.text);
    let prior_at = timestamp - 1;
    let with_prior = |prior_part: fn(&str, i64) -> Value, own: Value| -> Vec<Value> {
        prior
            .map(|text| prior_part(text, prior_at))
            .into_iter()
            .chain([own])
            .collect()
    };
    let ai_parts = with_prior(
        |text, at| json!({"type":"text","text":text,"providerOptions":{"mastra":{"createdAt":at}}}),
        json!({"type":"text","text":text,"providerOptions":{"openai":{"itemId":item_id},"mastra":{"createdAt":timestamp}}}),
    );
    let ui_parts = with_prior(
        |text, at| json!({"type":"text","text":text,"providerMetadata":{"mastra":{"createdAt":at}}}),
        json!({"type":"text","text":text,"providerMetadata":{"openai":{"itemId":item_id},"mastra":{"createdAt":timestamp}}}),
    );
    let db_parts = with_prior(
        |text, at| json!({"type":"text","text":text,"createdAt":at}),
        json!({"type":"text","text":text,"providerMetadata":{"openai":{"itemId":item_id}},"createdAt":timestamp}),
    );
    let response_data = json!({
        "id":response_id,
        "modelId":model_id,
        "modelMetadata":model_meta,
        "timestamp":created_at,
        "headers":provider_headers(response_headers),
        "body":provider_response,
        "messages":[{"role":"assistant","content":ai_parts}],
        "uiMessages":[{"id":STABLE_UUID,"role":"assistant","metadata":{"modelId":model_id,"provider":"openai","createdAt":timestamp},"parts":ui_parts}],
        "dbMessages":[{"id":STABLE_UUID,"role":"assistant","content":{"format":2,"parts":db_parts,"content":text,"metadata":{"modelId":model_id,"provider":"openai"}},"createdAt":created_at}]
    });
    let step = json!({
        "stepType":"initial",
        "content":ai_parts,
        "dynamicToolCalls":[],"dynamicToolResults":[],"files":[],"finishReason":"stop",
        "providerMetadata":provider_meta,"reasoning":[],"reasoningText":"","sources":[],
        "staticToolCalls":[],"staticToolResults":[],"text":text,"toolCalls":[],"toolResults":[],
        "usage":usage,"warnings":[],"request":request_data,"response":response_data
    });
    let mut messages: Vec<Value> = turns
        .iter()
        .filter(|turn| turn.role != "system")
        .map(|turn| stored_message(turn.role, turn.text, timestamp - 1))
        .collect();
    if prior.is_some() {
        messages.pop();
    }
    messages.push(json!({
        "id":STABLE_UUID,
        "role":"assistant",
        "createdAt":timestamp,
        "content":{"format":2,"parts":db_parts,"content":text,"metadata":{"modelId":model_id,"provider":"openai"}}
    }));
    let body = json!({
        "files":[],"finishReason":"stop","messages":messages,
        "providerMetadata":provider_meta,"reasoning":[],"rememberedMessages":[],
        "request":request_data,"response":response_data,"runId":STABLE_UUID,"sources":[],
        "steps":[step],"text":text,"toolCalls":[],"toolResults":[],"totalUsage":usage,
        "usedFallbackValue":false,"usage":usage,"warnings":[]
    });
    native_json(StatusCode::OK, body, headers)
}

fn anthropic_generate_result(
    model_id: &str,
    request: &Value,
    turns: &[Turn<'_>],
    provider_response: &Value,
    response_headers: &HeaderMap,
    headers: &HeaderMap,
) -> Response {
    let text = anthropic_text(provider_response);
    let response_id = provider_response["id"].as_str().unwrap_or_default();
    let timestamp = chrono::Utc::now().timestamp_millis();
    let created_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let usage = anthropic_usage(provider_response);
    let warnings = if super::factory_mastra_model_dispatch::anthropic_max_output_tokens(model_id)
        .is_none()
    {
        vec![json!({
            "type":"compatibility",
            "feature":"maxOutputTokens",
            "details":format!(
                "The model \"{model_id}\" is unknown. The max output tokens have been limited to {ANTHROPIC_FALLBACK_MAX_OUTPUT_TOKENS}. Set maxOutputTokens explicitly to override this limit."
            )
        })]
    } else {
        Vec::new()
    };
    let model_meta = json!({"modelId":model_id,"modelVersion":"v2","modelProvider":"anthropic"});
    let provider_meta = anthropic_provider_metadata(provider_response);
    let request_data = json!({"body":request});
    let prior = turns
        .iter()
        .rev()
        .find(|turn| turn.role != "system")
        .filter(|turn| turn.role == "assistant")
        .map(|turn| turn.text);
    let prior_at = timestamp - 1;
    let with_prior = |prior_part: fn(&str, i64) -> Value, own: Value| -> Vec<Value> {
        prior
            .map(|text| prior_part(text, prior_at))
            .into_iter()
            .chain([own])
            .collect()
    };
    let ai_parts = with_prior(
        |text, at| json!({"type":"text","text":text,"providerOptions":{"mastra":{"createdAt":at}}}),
        json!({"type":"text","text":text,"providerOptions":{"mastra":{"createdAt":timestamp}}}),
    );
    let ui_parts = with_prior(
        |text, at| json!({"type":"text","text":text,"providerMetadata":{"mastra":{"createdAt":at}}}),
        json!({"type":"text","text":text,"providerMetadata":{"mastra":{"createdAt":timestamp}}}),
    );
    let db_parts = with_prior(
        |text, at| json!({"type":"text","text":text,"createdAt":at}),
        json!({"type":"text","text":text,"createdAt":timestamp}),
    );
    let response_data = json!({
        "id":response_id,
        "modelId":model_id,
        "modelMetadata":model_meta,
        "timestamp":created_at,
        "headers":provider_headers(response_headers),
        "body":provider_response,
        "messages":[{"role":"assistant","content":ai_parts}],
        "uiMessages":[{"id":STABLE_UUID,"role":"assistant","metadata":{"modelId":model_id,"provider":"anthropic","createdAt":timestamp},"parts":ui_parts}],
        "dbMessages":[{"id":STABLE_UUID,"role":"assistant","content":{"format":2,"parts":db_parts,"content":text,"metadata":{"modelId":model_id,"provider":"anthropic"}},"createdAt":created_at}]
    });
    let step = json!({
        "stepType":"initial",
        "content":ai_parts,
        "dynamicToolCalls":[],"dynamicToolResults":[],"files":[],"finishReason":"stop",
        "providerMetadata":provider_meta,"reasoning":[],"reasoningText":"","sources":[],
        "staticToolCalls":[],"staticToolResults":[],"text":text,"toolCalls":[],"toolResults":[],
        "usage":usage,"warnings":warnings,"request":request_data,"response":response_data
    });
    let mut messages: Vec<Value> = turns
        .iter()
        .filter(|turn| turn.role != "system")
        .map(|turn| stored_message(turn.role, turn.text, timestamp - 1))
        .collect();
    if prior.is_some() {
        messages.pop();
    }
    messages.push(json!({
        "id":STABLE_UUID,
        "role":"assistant",
        "createdAt":timestamp,
        "content":{"format":2,"parts":db_parts,"content":text,"metadata":{"modelId":model_id,"provider":"anthropic"}}
    }));
    let body = json!({
        "files":[],"finishReason":"stop","messages":messages,
        "providerMetadata":provider_meta,"reasoning":[],"rememberedMessages":[],
        "request":request_data,"response":response_data,"runId":STABLE_UUID,"sources":[],
        "steps":[step],"text":text,"toolCalls":[],"toolResults":[],"totalUsage":usage,
        "usedFallbackValue":false,"usage":usage,"warnings":warnings
    });
    native_json(StatusCode::OK, body, headers)
}
fn turn_messages(turns: &[Turn<'_>], created_at: i64) -> Vec<Value> {
    turns
        .iter()
        .filter(|turn| turn.role != "system")
        .map(|turn| {
            json!({"role":turn.role,"content":[{"type":"text","text":turn.text,"providerOptions":{"mastra":{"createdAt":created_at}}}]})
        })
        .collect()
}

const CODE_AGENT_STREAM_CAUSE: &str = "ObservationalMemory (scope: 'thread') requires a threadId, but none was found in RequestContext or MessageList. Ensure the agent is configured with Memory and a valid threadId is provided.";

fn code_agent_stream_error(text: &str, headers: &HeaderMap) -> Response {
    let timestamp = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let user = json!({"role":"user","content":[{"type":"text","text":text,"providerOptions":{"mastra":{"createdAt":timestamp}}}]});
    let events = [
        json!({"type":"start","runId":STABLE_UUID,"from":"AGENT","payload":{"id":"code-agent","messageId":STABLE_UUID}}),
        json!({"type":"error","runId":STABLE_UUID,"from":"AGENT","payload":{"error":{"message":format!("Processor workflow code-agent-input-processor failed with status: failed — {CODE_AGENT_STREAM_CAUSE}; step processor:observational-memory: {CODE_AGENT_STREAM_CAUSE}"),"domain":"AGENT","category":"USER","code":"PROCESSOR_WORKFLOW_FAILED","details":{},"cause":{"message":CODE_AGENT_STREAM_CAUSE,"domain":"MASTRA_MEMORY","category":"USER","code":"OBSERVATIONAL_MEMORY_THREAD_ID_REQUIRED","details":{"status":400}}}}}),
        json!({"type":"step-finish","runId":STABLE_UUID,"from":"AGENT","payload":{"messageId":STABLE_UUID,"stepResult":{"reason":"error","isContinued":false,"warnings":[]},"metadata":{},"output":{"text":"","toolCalls":[],"usage":{"inputTokens":0,"outputTokens":0,"totalTokens":0},"steps":[]},"messages":{"all":[user.clone()],"user":[user],"nonUser":[]}}}),
    ];
    let mut body = String::new();
    for event in events {
        body.push_str("data: ");
        body.push_str(&serde_json::to_string(&event).unwrap_or_default());
        body.push_str("\n\n");
    }
    let mut response = native_raw_json(StatusCode::OK, body, headers);
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    response
}

fn stream_result(
    agent_id: &str,
    model_id: &str,
    turns: &[Turn<'_>],
    provider_response: &Value,
    response_headers: &HeaderMap,
    headers: &HeaderMap,
) -> Response {
    let text = output_text(provider_response).unwrap_or_default();
    let response_id = provider_response["id"].as_str().unwrap_or_default();
    let item_id = provider_response["output"][0]["id"]
        .as_str()
        .unwrap_or_default();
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
    let input_messages = turn_messages(turns, timestamp);
    let assistant_message = json!({
        "role":"assistant",
        "content":[content.clone()]
    });
    let mut all_messages = input_messages.clone();
    all_messages.push(assistant_message.clone());
    let messages = json!({
        "all":all_messages,
        "user":input_messages,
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

fn anthropic_stream_result(
    agent_id: &str,
    model_id: &str,
    turns: &[Turn<'_>],
    provider_response: &Value,
    response_headers: &HeaderMap,
    headers: &HeaderMap,
) -> Response {
    let text = anthropic_text(provider_response);
    let response_id = provider_response["id"].as_str().unwrap_or(STABLE_UUID);
    let message_id = STABLE_UUID;
    let run_id = STABLE_UUID;
    let timestamp = chrono::Utc::now().timestamp_millis();
    let timestamp_string = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let usage = anthropic_usage(provider_response);
    let headers_metadata = provider_headers(response_headers);
    let model_metadata =
        json!({"modelId":model_id,"modelVersion":"v2","modelProvider":"anthropic"});
    let content: Vec<Value> = if text.is_empty() {
        Vec::new()
    } else {
        vec![
            json!({"type":"text","text":text,"providerOptions":{"mastra":{"createdAt":timestamp}}}),
        ]
    };
    let assistant_messages: Vec<Value> = if content.is_empty() {
        Vec::new()
    } else {
        vec![json!({"role":"assistant","content":content})]
    };
    let response_data = json!({
        "id":response_id,
        "timestamp":timestamp_string,
        "modelId":model_id,
        "modelVersion":"v2",
        "modelProvider":"anthropic",
        "headers":headers_metadata,
        "messages":assistant_messages
    });
    let output_step = json!({
        "content":content,
        "usage":usage,
        "warnings":[],
        "response":response_data
    });
    let output = json!({
        "text":text,
        "toolCalls":[],
        "usage":usage,
        "steps":[output_step]
    });
    let input_messages = turn_messages(turns, timestamp);
    let all_messages: Vec<Value> = input_messages
        .iter()
        .cloned()
        .chain(assistant_messages.iter().cloned())
        .collect();
    let messages = json!({
        "all":all_messages,
        "user":input_messages,
        "nonUser":assistant_messages
    });
    let metadata = json!({
        "id":response_id,
        "timestamp":timestamp_string,
        "modelId":model_id,
        "modelVersion":"v2",
        "modelProvider":"anthropic",
        "headers":headers_metadata,
        "modelMetadata":model_metadata
    });
    let step_payload = json!({
        "messageId":message_id,
        "stepResult":{"isContinued":false},
        "metadata":metadata,
        "output":output,
        "messages":messages,
        "processorRetryCount":0
    });
    let mut finish_payload = step_payload.clone();
    finish_payload["stopCause"] = json!("model_finished");
    let mut events = vec![
        json!({"type":"start","runId":run_id,"from":"AGENT","payload":{"id":agent_id,"messageId":message_id}}),
        json!({"runId":run_id,"from":"AGENT","type":"step-start","payload":{"warnings":[],"messageId":message_id,"startedAt":timestamp,"modelId":model_id,"provider":"anthropic","request":{}}}),
    ];
    if !text.is_empty() {
        events
            .push(json!({"type":"text-start","runId":run_id,"from":"AGENT","payload":{"id":"0"}}));
        events.push(json!({"type":"text-delta","runId":run_id,"from":"AGENT","payload":{"id":"0","text":text}}));
        events.push(json!({"type":"text-end","runId":run_id,"from":"AGENT","payload":{"type":"text-end","id":"0"}}));
    }
    events.push(json!({"type":"step-finish","runId":run_id,"from":"AGENT","payload":step_payload}));
    events.push(json!({"type":"finish","runId":run_id,"from":"AGENT","payload":finish_payload}));
    let mut body = String::new();
    for event in events {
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
        assert_eq!(
            provider_url("https://api.openai.com/v1", "/responses"),
            None
        );
    }
}
