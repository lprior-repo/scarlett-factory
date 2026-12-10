//! Narrow native implementation of explicit-model agent generate/stream requests.

#![forbid(unsafe_code)]

use axum::body::{HttpBody, to_bytes};
use axum::extract::{Extension, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use factory_turn::rig_boundary::{
    Exchange, Speaker, Turn, anthropic_max_output_tokens, anthropic_stream,
    anthropic_stream_frames, anthropic_unary,
};
use factory_turn::rig_http::RigHttp;
use serde_json::{Value, json};

use std::sync::Arc;

use super::factory_catalog_routes::CustomProviders;
use super::factory_mastra_model_dispatch::anthropic_text;
use super::factory_oauth_credential;
use super::factory_request_auth::resolve_request_auth;
use super::{
    Original, ProjectReads, local_mutation_request, native_json, native_raw_json, original,
};

const BODY_LIMIT: usize = 4 * 1024 * 1024;
const STABLE_UUID: &str = "00000000-0000-4000-8000-000000000000";

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    Extension(custom): Extension<Arc<CustomProviders>>,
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
    // Code SDK processors derive prompts and memory from per-request session context.
    if agent_id == "code-agent" {
        return original::proxy(State(original), request).await;
    }
    if !matches!(action, "generate" | "stream") || request.method() != Method::POST {
        return original::proxy(State(original), request).await;
    }
    let auth = resolve_request_auth(&request);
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
    if provider == "anthropic" && !model_id.is_empty() {
        let native = anthropic_generate(
            &headers,
            &input,
            messages,
            &agent,
            agent_id,
            model_id,
            action == "stream",
        )
        .await;
        return match native {
            Some(response) => response,
            None => proxy_with_body(original, parts, axum::body::Body::from(bytes)).await,
        };
    }
    if provider != "openai" || model_id.is_empty() {
        return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await;
    }
    // A stored OAuth sign-in is refreshed here and used by the original, whose OAuth transport
    // is not native yet. A failed refresh is left to the original to report.
    if let Ok(auth) = &auth
        && custom.credentials_ready().await
    {
        let stored = factory_oauth_credential::refresh_stored_sign_in(
            &storage.pool,
            custom.secret_key(),
            &auth.org_id,
            &auth.user_id,
            "openai-codex",
        )
        .await;
        let has_sign_in = match stored {
            Ok(found) => found,
            Err(error) => {
                tracing::warn!(%error, "stored sign-in refresh failed");
                true
            }
        };
        if has_sign_in {
            return proxy_with_body(original, parts, axum::body::Body::from(bytes)).await;
        }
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
            &provider_response,
            &provider_headers,
            &headers,
        )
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

pub(super) async fn post_responses(
    provider_body: &Value,
) -> Option<reqwest::Result<reqwest::Response>> {
    let base_url = std::env::var("OPENAI_BASE_URL").unwrap_or_default();
    let provider_url = provider_url(&base_url, "responses")?;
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

fn provider_url(base: &str, endpoint: &str) -> Option<String> {
    let url = reqwest::Url::parse(base).ok()?;
    let host = url.host_str()?;
    if !url.scheme().eq_ignore_ascii_case("http") || !matches!(host, "127.0.0.1" | "::1") {
        return None;
    }
    Some(format!("{}/{endpoint}", base.trim_end_matches('/')))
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

/// Native `@ai-sdk/anthropic` Messages call for an `anthropic/<model>` generate or stream. Like
/// the openai path it needs a loopback `ANTHROPIC_BASE_URL`. `None` is returned before any request
/// is sent, so the caller falls back to the original server.
async fn anthropic_generate(
    headers: &HeaderMap,
    input: &Value,
    messages: &[Value],
    agent: &Value,
    agent_id: &str,
    model_id: &str,
    stream: bool,
) -> Option<Response> {
    if messages
        .iter()
        .any(|message| !matches!(message["role"].as_str(), Some("user" | "assistant")))
    {
        return None;
    }
    let max_tokens = anthropic_max_output_tokens(model_id)?;
    let base_url = std::env::var("ANTHROPIC_BASE_URL").unwrap_or_default();
    let origin = anthropic_origin(&base_url)?;
    let instructions = input
        .get("instructions")
        .and_then(Value::as_str)
        .or_else(|| agent.get("instructions").and_then(Value::as_str))
        .unwrap_or_default();
    let contents: Vec<&str> = messages
        .iter()
        .map(|message| message["content"].as_str().unwrap_or_default())
        .collect();
    let instruction = [instructions];
    let mut turns = Vec::with_capacity(messages.len() + 1);
    if !instructions.is_empty() {
        turns.push(Turn {
            speaker: Speaker::System,
            parts: &instruction,
        });
    }
    for (message, text) in messages.iter().zip(&contents) {
        let speaker = if message["role"] == "user" {
            Speaker::User
        } else {
            Speaker::Assistant
        };
        turns.push(Turn {
            speaker,
            parts: std::slice::from_ref(text),
        });
    }
    let exchange = Exchange {
        model: model_id,
        max_tokens: Some(max_tokens),
        turns: &turns,
    };
    let api_key = std::env::var("ANTHROPIC_API_KEY").unwrap_or_default();
    let wire = if stream {
        anthropic_stream(&api_key, &exchange)
    } else {
        anthropic_unary(&api_key, &exchange)
    }
    .ok()?;
    let user_text = messages
        .iter()
        .rev()
        .find(|message| message["role"] == "user")
        .and_then(|message| message["content"].as_str())
        .unwrap_or_default();
    let response = match RigHttp::new(origin).ok()?.send_raw(&wire).await {
        Ok(response) if response.status / 100 == 2 => response,
        Ok(response) => {
            return Some(native_json(
                StatusCode::BAD_GATEWAY,
                json!({"error":format!("Model provider returned HTTP {}", response.status)}),
                headers,
            ));
        }
        Err(error) => {
            eprintln!("Native model provider error: {error}");
            return Some(native_json(
                StatusCode::BAD_GATEWAY,
                json!({"error":"Model provider request failed"}),
                headers,
            ));
        }
    };
    if stream {
        let Some(reply) =
            anthropic_stream_frames(&response.body).and_then(|frames| anthropic_reply(&frames))
        else {
            return Some(native_json(
                StatusCode::BAD_GATEWAY,
                json!({"error":"Invalid response from model provider"}),
                headers,
            ));
        };
        return Some(anthropic_stream_result(
            agent_id,
            model_id,
            user_text,
            &reply,
            &response.headers,
            headers,
        ));
    }
    let Ok(provider_response) = serde_json::from_slice::<Value>(&response.body) else {
        return Some(native_json(
            StatusCode::BAD_GATEWAY,
            json!({"error":"Invalid response from model provider"}),
            headers,
        ));
    };
    Some(anthropic_generate_result(
        model_id,
        &wire.body,
        user_text,
        &provider_response,
        &response.headers,
        headers,
    ))
}

/// The fields of a Messages stream that the native stream reply is built from.
struct AnthropicReply {
    id: String,
    deltas: Vec<String>,
    usage: Value,
    stop_reason: Value,
    stop_sequence: Value,
    container: Value,
    context_management: Value,
}

/// Folds Messages stream frames into one reply. `None` when a frame is an error or the stream
/// never started a message.
fn anthropic_reply(frames: &[Value]) -> Option<AnthropicReply> {
    let mut reply = AnthropicReply {
        id: String::new(),
        deltas: Vec::new(),
        usage: json!({}),
        stop_reason: Value::Null,
        stop_sequence: Value::Null,
        container: Value::Null,
        context_management: Value::Null,
    };
    for frame in frames {
        match frame["type"].as_str()? {
            "message_start" => {
                reply.id = frame["message"]["id"].as_str()?.to_owned();
                merge_usage(&mut reply.usage, &frame["message"]["usage"]);
            }
            "content_block_delta" if frame["delta"]["type"] == "text_delta" => {
                reply
                    .deltas
                    .push(frame["delta"]["text"].as_str()?.to_owned());
            }
            "message_delta" => {
                reply.stop_reason = frame["delta"]["stop_reason"].clone();
                reply.stop_sequence = frame["delta"]["stop_sequence"].clone();
                reply.container = frame["delta"]["container"].clone();
                reply.context_management = frame["context_management"].clone();
                merge_usage(&mut reply.usage, &frame["usage"]);
            }
            "error" => return None,
            _ => {}
        }
    }
    (!reply.id.is_empty()).then_some(reply)
}

fn merge_usage(usage: &mut Value, update: &Value) {
    if let (Some(target), Some(source)) = (usage.as_object_mut(), update.as_object()) {
        target.extend(source.clone());
    }
}

fn anthropic_stream_result(
    agent_id: &str,
    model_id: &str,
    user_text: &str,
    reply: &AnthropicReply,
    response_headers: &HeaderMap,
    headers: &HeaderMap,
) -> Response {
    let text = reply.deltas.concat();
    let message_id = STABLE_UUID;
    let run_id = STABLE_UUID;
    let text_id = STABLE_UUID;
    let timestamp = chrono::Utc::now().timestamp_millis();
    let timestamp_string = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let usage = anthropic_usage(&reply.usage);
    let provider_metadata = json!({"anthropic":{
        "usage":reply.usage,
        "cacheCreationInputTokens":reply.usage["cache_creation_input_tokens"],
        "stopSequence":reply.stop_sequence,
        "iterations":reply.usage["iterations"],
        "container":reply.container,
        "contextManagement":reply.context_management
    }});
    let headers_metadata = provider_headers(response_headers);
    let model_metadata =
        json!({"modelId":model_id,"modelVersion":"v2","modelProvider":"anthropic"});
    let content = json!({
        "type":"text",
        "text":text,
        "providerOptions":{"mastra":{"createdAt":timestamp}}
    });
    let response_data = json!({
        "id":reply.id,
        "timestamp":timestamp_string,
        "modelId":model_id,
        "headers":headers_metadata,
        "messages":[{"role":"assistant","content":[content.clone()]}]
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
    let assistant_message = json!({"role":"assistant","content":[content]});
    let messages = json!({
        "all":[user_message.clone(), assistant_message.clone()],
        "user":[user_message],
        "nonUser":[assistant_message]
    });
    let metadata = json!({
        "providerMetadata":provider_metadata,
        "id":reply.id,
        "timestamp":timestamp_string,
        "modelId":model_id,
        "headers":headers_metadata,
        "modelMetadata":model_metadata
    });
    let step_payload = json!({
        "messageId":message_id,
        "stepResult":{"reason":"stop","rawReason":reply.stop_reason,"isContinued":false},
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
        json!({"type":"text-start","runId":run_id,"from":"AGENT","payload":{"id":text_id}}),
    ];
    for delta in &reply.deltas {
        events.push(json!({"type":"text-delta","runId":run_id,"from":"AGENT","payload":{"id":text_id,"text":delta}}));
    }
    events.push(json!({"type":"text-end","runId":run_id,"from":"AGENT","payload":{"type":"text-end","id":text_id}}));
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

/// The origin of a loopback `ANTHROPIC_BASE_URL` that ends in `/v1`. Rig sends `/v1/messages` to it.
fn anthropic_origin(base: &str) -> Option<&str> {
    let origin = base.trim_end_matches('/').strip_suffix("/v1")?;
    let url = reqwest::Url::parse(origin).ok()?;
    let host = url.host_str()?;
    (url.scheme().eq_ignore_ascii_case("http") && matches!(host, "127.0.0.1" | "::1"))
        .then_some(origin)
}

/// `@ai-sdk/anthropic`'s usage conversion. The raw Messages usage object is kept under `raw`.
fn anthropic_usage(usage: &Value) -> Value {
    let input = usage["input_tokens"].as_u64().unwrap_or_default();
    let output = usage["output_tokens"].as_u64().unwrap_or_default();
    let cache_read = usage["cache_read_input_tokens"]
        .as_u64()
        .unwrap_or_default();
    let cache_write = usage["cache_creation_input_tokens"]
        .as_u64()
        .unwrap_or_default();
    json!({
        "inputTokens":input,
        "outputTokens":output,
        "totalTokens":input + output,
        "cachedInputTokens":cache_read,
        "cacheCreationInputTokens":cache_write,
        "raw":{
            "inputTokens":{"total":input,"noCache":input,"cacheRead":cache_read,"cacheWrite":cache_write},
            "outputTokens":{"total":output},
            "raw":usage
        }
    })
}

fn anthropic_generate_result(
    model_id: &str,
    request: &Value,
    user_text: &str,
    provider_response: &Value,
    response_headers: &HeaderMap,
    headers: &HeaderMap,
) -> Response {
    let text = anthropic_text(provider_response).unwrap_or_default();
    let response_id = provider_response["id"].as_str().unwrap_or_default();
    let timestamp = chrono::Utc::now().timestamp_millis();
    let created_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let usage_raw = &provider_response["usage"];
    let usage = anthropic_usage(usage_raw);
    let provider_meta = json!({"anthropic":{
        "cacheCreationInputTokens":usage_raw["cache_creation_input_tokens"],
        "container":provider_response["container"],
        "contextManagement":provider_response["context_management"],
        "iterations":usage_raw["iterations"],
        "stopSequence":provider_response["stop_sequence"],
        "usage":usage_raw
    }});
    let model_meta = json!({"modelId":model_id,"modelVersion":"v2","modelProvider":"anthropic"});
    let request_data = json!({"body":request});
    let response_data = json!({
        "id":response_id,
        "modelId":model_id,
        "modelMetadata":model_meta,
        "timestamp":created_at,
        "headers":provider_headers(response_headers),
        "body":provider_response,
        "messages":[{"role":"assistant","content":[{"type":"text","text":text,"providerOptions":{"mastra":{"createdAt":timestamp}}}]}],
        "uiMessages":[{"id":STABLE_UUID,"role":"assistant","metadata":{"createdAt":timestamp,"modelId":model_id,"provider":"anthropic"},"parts":[{"type":"text","text":text,"providerMetadata":{"mastra":{"createdAt":timestamp}}}]}],
        "dbMessages":[{"id":STABLE_UUID,"role":"assistant","content":{"content":text,"format":2,"metadata":{"modelId":model_id,"provider":"anthropic"},"parts":[{"createdAt":timestamp,"text":text,"type":"text"}]},"createdAt":created_at}]
    });
    let message_user = json!({
        "id":STABLE_UUID,
        "role":"user",
        "createdAt":timestamp - 1,
        "content":{"content":user_text,"format":2,"parts":[{"createdAt":timestamp - 1,"text":user_text,"type":"text"}]}
    });
    let message_assistant = json!({
        "id":STABLE_UUID,
        "role":"assistant",
        "createdAt":timestamp,
        "content":{"content":text,"format":2,"metadata":{"modelId":model_id,"provider":"anthropic"},"parts":[{"createdAt":timestamp,"text":text,"type":"text"}]}
    });
    let step = json!({
        "content":[{"type":"text","text":text,"providerOptions":{"mastra":{"createdAt":timestamp}}}],
        "dynamicToolCalls":[],"dynamicToolResults":[],"files":[],"finishReason":"stop",
        "providerMetadata":provider_meta,"reasoning":[],"reasoningText":"","request":request_data,
        "response":response_data,"sources":[],"staticToolCalls":[],"staticToolResults":[],
        "stepType":"initial","text":text,"toolCalls":[],"toolResults":[],"usage":usage,"warnings":[]
    });
    let body = json!({
        "files":[],"finishReason":"stop","messages":[message_user,message_assistant],
        "providerMetadata":provider_meta,"reasoning":[],"rememberedMessages":[],
        "request":request_data,"response":response_data,"runId":STABLE_UUID,"sources":[],
        "steps":[step],"text":text,"toolCalls":[],"toolResults":[],"totalUsage":usage,
        "usage":usage,"usedFallbackValue":false,"warnings":[]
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
        assert_eq!(provider_url("https://api.openai.com/v1", "responses"), None);
        assert_eq!(
            provider_url("http://127.0.0.1:4010/v1/", "messages"),
            Some("http://127.0.0.1:4010/v1/messages".to_owned())
        );
    }
}
