//! Narrow native implementation of explicit-model agent generate/stream requests.

#![forbid(unsafe_code)]

use axum::body::{HttpBody, to_bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use serde_json::{Value, json};

use super::{Original, local_mutation_request, native_json, native_raw_json, original};
use mastra_contracts::v8_json_diagnostic::json_parse_error;

const BODY_LIMIT: usize = 4 * 1024 * 1024;
const STABLE_UUID: &str = "00000000-0000-4000-8000-000000000000";
const NO_MODEL_ERROR: &str = "No model available: this run started without a controller session context, so no model selection could be resolved.";
const CODE_AGENT_PROCESSOR_ERROR: &str = "Processor workflow code-agent-output-processor failed with status: failed — ObservationalMemory (scope: 'thread') requires a threadId, but none was found in RequestContext or MessageList. Ensure the agent is configured with Memory and a valid threadId is provided.; step processor:observational-memory: ObservationalMemory (scope: 'thread') requires a threadId, but none was found in RequestContext or MessageList. Ensure the agent is configured with Memory and a valid threadId is provided.";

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
    if !input
        .get("activeTools")
        .and_then(Value::as_array)
        .is_some_and(Vec::is_empty)
    {
        return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await;
    }
    let model = match input.get("model") {
        None => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":NO_MODEL_ERROR}),
                &headers,
            );
        }
        Some(model) => match model.as_str() {
            Some(model) => model,
            None if model.is_number() => {
                return invalid_request(
                    &headers,
                    "model",
                    "Invalid input: expected string, received number",
                );
            }
            None => return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await,
        },
    };
    let Some((provider, model_id)) = model.split_once('/') else {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":format!(
                "[Agent:{}] - Failed to resolve model configuration",
                agent["name"].as_str().unwrap_or_default()
            )}),
            &headers,
        );
    };
    if provider != "openai" || model_id.is_empty() {
        return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await;
    }
    let instructions = match input.get("instructions") {
        None => agent.get("instructions").and_then(Value::as_str),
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
    if action == "stream" && (turns.len() > 1 || turns.iter().any(|turn| turn.role != "user")) {
        return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await;
    }
    if agent_id == "code-agent" {
        if action == "stream" || input.get("threadId").is_some() || input.get("memory").is_some() {
            return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await;
        }
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":CODE_AGENT_PROCESSOR_ERROR}),
            &headers,
        );
    }
    let mut provider_input = Vec::with_capacity(turns.len() + 1);
    if !instructions.is_empty() {
        provider_input.push(json!({"role":"system","content":instructions}));
    }
    provider_input.extend(turns.iter().map(provider_message));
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
    if is_stream {
        stream_result(
            agent_id,
            model_id,
            &provider_body,
            &provider_response,
            &provider_headers,
            &headers,
        )
    } else {
        generate_result(
            model_id,
            &provider_body,
            &turns,
            &provider_response,
            &provider_headers,
            &headers,
        )
    }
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
fn has_user_input(request: &Value) -> bool {
    request["input"]
        .as_array()
        .is_some_and(|input| input.iter().any(|message| message["role"] == "user"))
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
    let (all_messages, user_messages) = if has_user_input(request) {
        (
            json!([user_message, assistant_message.clone()]),
            json!([user_message]),
        )
    } else {
        (json!([assistant_message.clone()]), json!([]))
    };
    let messages = json!({
        "all":all_messages,
        "user":user_messages,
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
