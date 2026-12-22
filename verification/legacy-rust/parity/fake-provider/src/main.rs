use axum::{
    Json,
    body::to_bytes,
    extract::{Request, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{Router, get},
};
use serde_json::{Value, json};
use sha1::Sha1;
use sha2::{Digest, Sha256};

use std::borrow::Cow;
use std::env;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use tokio::fs::OpenOptions;
use tokio::io::AsyncWriteExt;
use tokio_rustls::{
    TlsAcceptor,
    rustls::{
        ServerConfig,
        pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
    },
};
use tower::ServiceExt;

const CREATED_AT: i64 = 1_700_000_000;
const MAX_BODY: usize = 4 * 1024 * 1024;

#[derive(Clone)]
struct SpeechState {
    log_path: Option<String>,
}

#[derive(serde::Serialize)]
struct SpeechPart {
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    filename: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    length: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sha1: Option<String>,
}

#[derive(serde::Serialize)]
struct SpeechLogEntry<'a> {
    method: &'a str,
    path: &'a str,
    authorization: Option<&'a str>,
    #[serde(rename = "userAgent")]
    user_agent: Option<&'a str>,
    #[serde(rename = "type")]
    content_type: &'a str,
    parts: &'a [SpeechPart],
}

#[derive(Clone)]
struct ProviderState {
    log_path: Option<String>,
    script: Option<Arc<Mutex<std::vec::IntoIter<Value>>>>,
}

fn digest(value: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(value.as_bytes());
    let result = hasher.finalize();
    hex::encode(result).chars().take(20).collect()
}

fn canonical_json(value: &Value) -> String {
    match value {
        Value::Array(arr) => {
            let items: Vec<String> = arr.iter().map(canonical_json).collect();
            format!("[{}]", items.join(","))
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let items: Vec<String> = keys
                .iter()
                .map(|k| {
                    format!(
                        "{}:{}",
                        serde_json::to_string(k).unwrap_or_else(|_| format!("\"{k}\"")),
                        canonical_json(&map[k.as_str()])
                    )
                })
                .collect();
            format!("{{{}}}", items.join(","))
        }
        other => serde_json::to_string(other).unwrap_or_else(|_| format!("{other:?}")),
    }
}

fn schema_value(schema: &Value, path: &str) -> Value {
    if let Some(enumerated) = schema["enum"].as_array()
        && let Some(first) = enumerated.first()
    {
        return first.clone();
    }
    if let Some(variants) = schema["anyOf"]
        .as_array()
        .or_else(|| schema["oneOf"].as_array())
        && let Some(first) = variants.first()
    {
        return schema_value(first, path);
    }
    if schema["type"] == "object" {
        let mut value = serde_json::Map::new();
        if let Some(properties) = schema["properties"].as_object() {
            for (key, child) in properties {
                let child_path = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{}.{}", path, key)
                };
                value.insert(key.clone(), schema_value(child, &child_path));
            }
        }
        Value::Object(value)
    } else if schema["type"] == "array" {
        let child_path = format!("{}[0]", path);
        Value::Array(vec![schema_value(&schema["items"], &child_path)])
    } else if schema["type"] == "number" || schema["type"] == "integer" {
        Value::Number(serde_json::Number::from(1))
    } else if schema["type"] == "boolean" {
        Value::Bool(true)
    } else {
        Value::String(format!("oracle:{}", path))
    }
}

const RAW_PROSE: &str = "Here are the items:\n{\"items\":[{\"input\":\"refund a duplicate charge\",\"groundTruth\":\"refunded\"}]}\nLet me know if you need more.";
const RAW_FENCED: &str = "```json\n{\"items\":[{\"input\":\"fenced input\"}]}\n```";
const RAW_TWO_OBJECTS: &str = "{\"items\":[]} then {\"items\":[{\"input\":\"second object\"}]}";
const RAW_TRUNCATED: &str = "{\"items\":[{\"input\":\"cut off mid";
const RAW_WRONG_TYPE: &str = "{\"items\":\"not an array\"}";
const RAW_NESTED: &str = "{\"items\":[{\"input\":5}]}";
const RAW_EXTRA_KEYS: &str =
    "{\"items\":[{\"input\":\"extra keys\",\"unexpected\":true}],\"note\":\"ignored\"}";

const SCHEMA_PROMPT: &str = "Return JSON that conforms to the following schema: ";

fn find_raw_output(text: &str) -> Option<&'static str> {
    if text.contains("[raw-prose]") {
        Some(RAW_PROSE)
    } else if text.contains("[raw-fenced]") {
        Some(RAW_FENCED)
    } else if text.contains("[raw-two-objects]") {
        Some(RAW_TWO_OBJECTS)
    } else if text.contains("[raw-truncated]") {
        Some(RAW_TRUNCATED)
    } else if text.contains("[raw-wrong-type]") {
        Some(RAW_WRONG_TYPE)
    } else if text.contains("[raw-nested]") {
        Some(RAW_NESTED)
    } else if text.contains("[raw-extra-keys]") {
        Some(RAW_EXTRA_KEYS)
    } else {
        None
    }
}

fn request_schema<'a>(request: &'a Value) -> Option<Cow<'a, Value>> {
    if request["generationConfig"]["responseSchema"].is_object() {
        return Some(Cow::Borrowed(
            &request["generationConfig"]["responseSchema"],
        ));
    }
    if request["text"]["format"]["type"] == "json_schema" {
        return Some(Cow::Borrowed(&request["text"]["format"]["schema"]));
    }
    if request["output_config"]["format"]["type"] == "json_schema" {
        return Some(Cow::Borrowed(&request["output_config"]["format"]["schema"]));
    }
    if let Some(tools) = request["tools"].as_array() {
        for tool in tools {
            if tool["name"] == "json"
                && tool["input_schema"].is_object()
                && request["tool_choice"]["name"] == "json"
            {
                return Some(Cow::Borrowed(&tool["input_schema"]));
            }
        }
    }
    if request["response_format"]["type"] == "json_schema" {
        return Some(Cow::Borrowed(
            &request["response_format"]["json_schema"]["schema"],
        ));
    }
    if request["response_format"]["type"] != "json_object" {
        return None;
    }
    if let Some(messages) = request["messages"].as_array() {
        for msg in messages {
            if let Some(content) = msg["content"].as_str()
                && content.starts_with(SCHEMA_PROMPT)
                && let Ok(schema) = serde_json::from_str(&content[SCHEMA_PROMPT.len()..])
            {
                return Some(Cow::Owned(schema));
            }
        }
    }
    None
}

fn structured_text(request: &Value, text: &str) -> Option<String> {
    if let Some(schema) = request_schema(request) {
        if let Some(raw) = find_raw_output(text) {
            return Some(raw.to_string());
        }
        if text.contains("[schema-invalid]") {
            return None;
        }
        return serde_json::to_string(&schema_value(&schema, "")).ok();
    }
    None
}

fn gemini_prompt_text(request: &Value) -> String {
    if let Some(contents) = request["contents"].as_array() {
        let last_user = contents.iter().rev().find(|c| c["role"] == "user");
        if let Some(user) = last_user
            && let Some(parts) = user["parts"].as_array()
        {
            return parts
                .iter()
                .filter_map(|p| p["text"].as_str())
                .collect::<Vec<_>>()
                .join("");
        }
    }
    String::new()
}

fn response_text(request: &Value) -> String {
    let input = &request["input"];
    let messages = input.as_array();
    let last_user = messages.and_then(|m| m.iter().rev().find(|m| m["role"] == "user"));
    let content = last_user.and_then(|m| m["content"].as_str());
    let text = match content {
        Some(c) => c.to_string(),
        None => {
            if let Some(parts) = last_user.and_then(|m| m["content"].as_array()) {
                parts
                    .iter()
                    .filter_map(|p| p["text"].as_str())
                    .collect::<Vec<_>>()
                    .join("")
            } else if input.is_string() {
                input.as_str().unwrap_or_default().to_string()
            } else {
                String::new()
            }
        }
    };

    if !text.is_empty() {
        return format!("oracle:{}", text);
    }

    let chat_messages = request["messages"].as_array();
    let chat_user = chat_messages.and_then(|m| m.iter().rev().find(|m| m["role"] == "user"));
    let chat_content = chat_user.and_then(|m| m["content"].as_str());
    if let Some(c) = chat_content {
        return format!("oracle:{}", c);
    }

    let gemini_text = gemini_prompt_text(request);
    if !gemini_text.is_empty() {
        return format!("oracle:{}", gemini_text);
    }

    "oracle:".to_string()
}

fn marked_tool_call(text: &str) -> Option<(&str, &str)> {
    if !text.contains("[tool]") {
        return None;
    }
    text.lines()
        .find_map(|line| line.strip_prefix("FAKE_TOOL_CALL "))?
        .split_once(' ')
}

fn anthropic_mixed_text(text: &str) -> Option<&'static str> {
    if text.contains("[anthropic-tool-first]") {
        Some("oracle:Trailing text follows the task call.")
    } else if text.contains("[anthropic-mixed-text]") {
        Some("oracle:The task was identified and will be recorded.")
    } else {
        None
    }
}

fn anthropic_tool_first(text: &str) -> bool {
    text.contains("[anthropic-tool-first]")
}

fn function_name(tool: &Value) -> Option<&str> {
    if tool["function"].is_object() {
        tool["function"]["name"].as_str()
    } else {
        tool["name"].as_str()
    }
}

fn tool_call(request: &Value, request_id: &str, text: &str) -> Option<Value> {
    if let Some(start) = text.find("[tool:") {
        let rest = &text[start + "[tool:".len()..];
        let (name, after) = rest.split_once(']').unwrap_or((rest, ""));
        let arguments =
            serde_json::from_str::<Value>(after.trim()).unwrap_or_else(|_| json!({"input": text}));
        return Some(json!({
            "id": format!("call_{request_id}"),
            "name": name,
            "arguments": arguments.to_string(),
        }));
    }
    if !text.contains("[tool]") {
        return None;
    }
    if let Some((name, arguments)) = marked_tool_call(text) {
        let tools = request["tools"].as_array()?;
        if !tools.iter().any(|tool| function_name(tool) == Some(name)) {
            return None;
        }
        return Some(json!({
            "id": format!("call_{request_id}"),
            "name": name,
            "arguments": arguments,
        }));
    }
    let tools = request["tools"].as_array()?;
    let tool = tools
        .iter()
        .find(|t| t["type"] == "function" || t["function"].is_object())?;
    let fn_obj = if tool["function"].is_object() {
        &tool["function"]
    } else {
        tool
    };
    let name = fn_obj["name"].as_str().unwrap_or("oracle_tool");
    Some(json!({
        "id": format!("call_{request_id}"),
        "name": name,
        "arguments": json!({"input": text}).to_string(),
    }))
}

fn model_of(request: &Value) -> &str {
    request["model"].as_str().unwrap_or("oracle-model")
}

fn response_object(request: &Value, request_id: &str, text: &str, call: Option<&Value>) -> Value {
    let output = match call {
        Some(call) => json!([{
            "id": format!("fc_{request_id}"),
            "type": "function_call",
            "status": "completed",
            "call_id": call["id"],
            "name": call["name"],
            "arguments": call["arguments"],
        }]),
        None => json!([{
            "id": format!("msg_{request_id}"),
            "type": "message",
            "role": "assistant",
            "status": "completed",
            "content": [{"type": "output_text", "text": text, "annotations": []}],
        }]),
    };
    json!({
        "id": format!("resp_{request_id}"),
        "object": "response",
        "created_at": CREATED_AT,
        "status": "completed",
        "model": model_of(request),
        "output": output,
        "usage": {"input_tokens": 4, "output_tokens": 2, "total_tokens": 6},
    })
}

fn chat_completion(request: &Value, request_id: &str, text: &str, call: Option<&Value>) -> Value {
    let message = match call {
        Some(call) => json!({
            "role": "assistant",
            "content": null,
            "tool_calls": [{
                "id": call["id"],
                "type": "function",
                "function": {"name": call["name"], "arguments": call["arguments"]},
            }],
        }),
        None => json!({"role": "assistant", "content": text}),
    };
    json!({
        "id": format!("chatcmpl_{request_id}"),
        "object": "chat.completion",
        "created": CREATED_AT,
        "model": model_of(request),
        "choices": [{
            "index": 0,
            "message": message,
            "finish_reason": if call.is_some() { "tool_calls" } else { "stop" },
        }],
        "usage": {"prompt_tokens": 4, "completion_tokens": 2, "total_tokens": 6},
    })
}

fn message_object(request: &Value, request_id: &str, text: &str) -> Value {
    json!({
        "id": format!("msg_{request_id}"),
        "type": "message",
        "role": "assistant",
        "model": model_of(request),
        "content": [{"type": "text", "text": text}],
        "stop_reason": "end_turn",
        "stop_sequence": null,
        "usage": {"input_tokens": 4, "output_tokens": 2},
    })
}

fn gemini_object(text: &str) -> Value {
    json!({
        "candidates": [{
            "content": {"role": "model", "parts": [{"text": text}]},
            "finishReason": "STOP",
            "index": 0,
        }],
        "usageMetadata": {"promptTokenCount": 4, "candidatesTokenCount": 2, "totalTokenCount": 6},
    })
}

fn json_response(status: StatusCode, body: Value) -> Response {
    (status, Json(body)).into_response()
}

fn sse_response(events: String) -> Response {
    (
        [
            ("content-type", "text/event-stream"),
            ("cache-control", "no-cache"),
            ("connection", "keep-alive"),
        ],
        events,
    )
        .into_response()
}

fn sse_event(events: &mut String, name: &str, data: &Value) {
    events.push_str(&format!("event: {name}\ndata: {data}\n\n"));
}

fn messages_stream(
    request: &Value,
    request_id: &str,
    text: &str,
    call: Option<&Value>,
    tool_first: bool,
) -> Response {
    let mut message = message_object(request, request_id, text);
    message["content"] = json!([]);
    message["stop_reason"] = Value::Null;
    message["usage"]["output_tokens"] = json!(0);
    let mut events = String::new();
    sse_event(
        &mut events,
        "message_start",
        &json!({"type":"message_start","message":message}),
    );
    let mut emit_block = |index, block, delta| {
        for (name, value) in [
            (
                "content_block_start",
                json!({"type":"content_block_start","index":index,"content_block":block}),
            ),
            (
                "content_block_delta",
                json!({"type":"content_block_delta","index":index,"delta":delta}),
            ),
            (
                "content_block_stop",
                json!({"type":"content_block_stop","index":index}),
            ),
        ] {
            sse_event(&mut events, name, &value);
        }
    };
    let order = if tool_first {
        [true, false]
    } else {
        [false, true]
    };
    let mut index = 0;
    for is_call in order {
        if is_call {
            if let Some(call) = call {
                emit_block(
                    index,
                    json!({"type":"tool_use","id":call["id"],"name":call["name"],"input":{}}),
                    json!({"type":"input_json_delta","partial_json":call["arguments"]}),
                );
                index += 1;
            }
        } else if !text.is_empty() {
            emit_block(
                index,
                json!({"type":"text","text":""}),
                json!({"type":"text_delta","text":text}),
            );
            index += 1;
        }
    }
    let stop = if call.is_some() {
        "tool_use"
    } else {
        "end_turn"
    };
    sse_event(
        &mut events,
        "message_delta",
        &json!({"type":"message_delta","delta":{"stop_reason":stop,"stop_sequence":null},"usage":{"output_tokens":2}}),
    );
    sse_event(&mut events, "message_stop", &json!({"type":"message_stop"}));
    sse_response(events)
}

fn responses_stream(request: &Value, request_id: &str, text: &str, call: Option<&Value>) -> String {
    let mut full = response_object(request, request_id, text, call);
    let terminal = match text {
        "oracle:[stream-token-limit]" => {
            full["status"] = json!("incomplete");
            full["incomplete_details"] = json!({"reason": "max_output_tokens"});
            "response.incomplete"
        }
        "oracle:[stream-content-filter]" => {
            full["status"] = json!("incomplete");
            full["incomplete_details"] = json!({"reason": "content_filter"});
            "response.incomplete"
        }
        "oracle:[stream-provider-failed]" => {
            full["status"] = json!("failed");
            full["error"] = json!({"code": "server_error", "message": "Provider could not finish"});
            "response.failed"
        }
        "oracle:[stream-invalid-request]" => {
            full["status"] = json!("failed");
            full["error"] =
                json!({"code": "invalid_request_error", "message": "Provider rejected the input"});
            "response.failed"
        }
        _ => "response.completed",
    };
    let id = full["id"].clone();
    let created = json!({"id": id, "created_at": CREATED_AT, "model": full["model"]});
    let mut events = String::new();
    sse_event(
        &mut events,
        "response.created",
        &json!({"type": "response.created", "response": created}),
    );
    sse_event(
        &mut events,
        "response.in_progress",
        &json!({"type": "response.in_progress", "response": created}),
    );
    let item = full["output"][0].clone();
    match call {
        Some(call) => {
            let mut in_progress = item.clone();
            in_progress["status"] = json!("in_progress");
            sse_event(
                &mut events,
                "response.output_item.added",
                &json!({"type": "response.output_item.added", "output_index": 0, "item": in_progress}),
            );
            sse_event(
                &mut events,
                "response.function_call_arguments.delta",
                &json!({"type": "response.function_call_arguments.delta", "item_id": item["id"], "output_index": 0, "call_id": call["id"], "delta": call["arguments"]}),
            );
            sse_event(
                &mut events,
                "response.function_call_arguments.done",
                &json!({"type": "response.function_call_arguments.done", "item_id": item["id"], "output_index": 0, "call_id": call["id"], "name": call["name"], "arguments": call["arguments"]}),
            );
        }
        None => {
            let part = json!({"type": "output_text", "text": text, "annotations": []});
            let mut in_progress = item.clone();
            in_progress["status"] = json!("in_progress");
            in_progress["content"] = json!([]);
            sse_event(
                &mut events,
                "response.output_item.added",
                &json!({"type": "response.output_item.added", "output_index": 0, "item": in_progress}),
            );
            sse_event(
                &mut events,
                "response.content_part.added",
                &json!({"type": "response.content_part.added", "item_id": item["id"], "output_index": 0, "content_index": 0, "part": {"type": "output_text", "text": "", "annotations": []}}),
            );
            sse_event(
                &mut events,
                "response.output_text.delta",
                &json!({"type": "response.output_text.delta", "item_id": item["id"], "output_index": 0, "delta": text}),
            );
            sse_event(
                &mut events,
                "response.output_text.done",
                &json!({"type": "response.output_text.done", "item_id": item["id"], "output_index": 0, "text": text}),
            );
            sse_event(
                &mut events,
                "response.content_part.done",
                &json!({"type": "response.content_part.done", "item_id": item["id"], "output_index": 0, "content_index": 0, "part": part}),
            );
        }
    }
    sse_event(
        &mut events,
        "response.output_item.done",
        &json!({"type": "response.output_item.done", "output_index": 0, "item": item}),
    );
    let frame = match text {
        "oracle:[stream-failed-type-only]" | "oracle:[stream-error-type-only]" => {
            Some(json!({"type":"invalid_request_error","message":"Typed provider failure"}))
        }
        "oracle:[stream-failed-numeric-code]" | "oracle:[stream-error-numeric-code]" => Some(
            json!({"type":"invalid_request_error","code":409,"message":"Numeric provider failure"}),
        ),
        "oracle:[stream-failed-code-and-type]" | "oracle:[stream-error-code-and-type]" => Some(
            json!({"type":"invalid_request_error","code":"overloaded","message":"Conflicting provider failure","unknown":"must not leak"}),
        ),
        "oracle:[stream-failed-missing-message]" => Some(json!({"code":"invalid_request_error"})),
        "oracle:[stream-error-flat-string-code]" => {
            Some(json!({"code":"409","message":"Conflict","param":null,"unknown":"must not leak"}))
        }
        _ => None,
    };
    let frame = match frame {
        Some(mut error) if text == "oracle:[stream-error-flat-string-code]" => {
            error["type"] = json!("error");
            error["sequence_number"] = json!(9);
            error
        }
        Some(error) if text.starts_with("oracle:[stream-error-") => {
            json!({"type":"error","sequence_number":9,"error":error})
        }
        Some(error) => {
            full["status"] = json!("failed");
            full["error"] = error;
            json!({"type":"response.failed","sequence_number":9,"response":full})
        }
        None => json!({"type":terminal,"sequence_number":9,"response":full}),
    };
    sse_event(
        &mut events,
        frame["type"].as_str().unwrap_or(terminal),
        &frame,
    );
    events.push_str("data: [DONE]\n\n");
    events
}

fn chat_stream(request: &Value, request_id: &str, text: &str, call: Option<&Value>) -> String {
    let id = format!("chatcmpl_{request_id}");
    let chunk = |delta: Value, finish: Value| {
        json!({
            "id": id,
            "object": "chat.completion.chunk",
            "created": CREATED_AT,
            "model": model_of(request),
            "choices": [{"index": 0, "delta": delta, "finish_reason": finish}],
        })
    };
    let mut events = String::new();
    events.push_str(&format!(
        "data: {}\n\n",
        chunk(json!({"role": "assistant"}), Value::Null)
    ));
    match call {
        Some(call) => events.push_str(&format!(
            "data: {}\n\n",
            chunk(json!({"tool_calls": [{"index": 0, "id": call["id"], "type": "function", "function": {"name": call["name"], "arguments": call["arguments"]}}]}), Value::Null)
        )),
        None => events.push_str(&format!("data: {}\n\n", chunk(json!({"content": text}), Value::Null))),
    }
    let finish = if call.is_some() { "tool_calls" } else { "stop" };
    events.push_str(&format!("data: {}\n\n", chunk(json!({}), json!(finish))));
    events.push_str("data: [DONE]\n\n");
    events
}

fn scripted_reply(step: &Value, request_id: &str) -> Result<(String, Option<Value>), Response> {
    match step["kind"].as_str() {
        Some("text") => Ok((step["text"].as_str().unwrap_or_default().to_string(), None)),
        Some("stream_error") => Ok((String::new(), None)),
        Some("tool") => Ok((
            String::new(),
            Some(json!({
                "id": format!("call_{request_id}"),
                "name": step["name"].clone(),
                "arguments": step["arguments"].to_string(),
            })),
        )),
        Some("error") => {
            let status = StatusCode::from_u16(step["status"].as_u64().unwrap_or(500) as u16)
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            Err(json_response(status, step["body"].clone()))
        }
        _ => Err(json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": format!("unknown fake-provider script step: {step}")}),
        )),
    }
}

fn chat_error_stream(request: &Value, request_id: &str, step: &Value) -> String {
    let id = format!("chatcmpl_{request_id}");
    let chunk = |delta: Value| {
        json!({
            "id": id,
            "object": "chat.completion.chunk",
            "created": CREATED_AT,
            "model": model_of(request),
            "choices": [{"index": 0, "delta": delta, "finish_reason": Value::Null}],
        })
    };
    let mut events = format!("data: {}\n\n", chunk(json!({"role":"assistant"})));
    if let Some(parts) = step["chunks"].as_array() {
        for part in parts.iter().filter_map(Value::as_str) {
            events.push_str(&format!("data: {}\n\n", chunk(json!({"content":part}))));
        }
    }
    events.push_str(&format!("data: {}\n\n", step["error"]));
    events
}

async fn handle_request(State(state): State<ProviderState>, request: Request) -> Response {
    let (head, request_body) = request.into_parts();

    let body_bytes = match axum::body::to_bytes(request_body, MAX_BODY).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({"error": "request body exceeds fake provider limit"}),
            );
        }
    };
    let body: Value = if body_bytes.is_empty() {
        Value::Null
    } else {
        match serde_json::from_slice(&body_bytes) {
            Ok(value) => value,
            Err(error) => {
                return json_response(StatusCode::BAD_REQUEST, json!({"error": error.to_string()}));
            }
        }
    };

    let path = head.uri.path();
    let request_id = digest(&format!("{}\n{}", path, canonical_json(&body)));
    let response = respond(&state, &head, path, &body, &request_id).await;
    log_exchange(&state, &head, path, &body, response).await
}

async fn log_exchange(
    state: &ProviderState,
    head: &axum::http::request::Parts,
    path: &str,
    body: &Value,
    response: Response,
) -> Response {
    let Some(log_path) = &state.log_path else {
        return response;
    };
    let (parts, response_body) = response.into_parts();
    let bytes = axum::body::to_bytes(response_body, MAX_BODY)
        .await
        .unwrap_or_default();
    let header = |name: &str| {
        parts
            .headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    let user_agent: Vec<_> = head
        .headers
        .get_all(axum::http::header::USER_AGENT)
        .iter()
        .map(|value| value.as_bytes())
        .collect();
    let entry = json!({
        "method": head.method.as_str(),
        "path": path,
        "body": body,
        "userAgent": user_agent,
        "response": {
            "status": parts.status.as_u16(),
            "headers": {"content-type": header("content-type"), "content-length": header("content-length")},
            "body": String::from_utf8_lossy(&bytes),
        },
    });
    if let Err(error) = append_entry(log_path, entry).await {
        return (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response();
    }
    Response::from_parts(parts, bytes.into())
}

async fn wait_for_release(step: &Value) -> Value {
    if let Some(arrived) = step["arrived"].as_str() {
        let _ = std::fs::write(arrived, b"");
    }
    let release = std::path::Path::new(step["release"].as_str().unwrap_or_default());
    let deadline = std::time::Instant::now()
        + std::time::Duration::from_secs(step["timeoutSecs"].as_u64().unwrap_or(120));
    while !release.exists() {
        if std::time::Instant::now() >= deadline {
            return json!({"kind": "error", "status": 504, "body": {"error": "fake-provider hold was never released"}});
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    step["then"].clone()
}

async fn respond(
    state: &ProviderState,
    head: &axum::http::request::Parts,
    path: &str,
    body: &Value,
    request_id: &str,
) -> Response {
    let scripted = match (&state.script, head.method == axum::http::Method::POST) {
        (Some(script), true) => match script.lock() {
            Ok(mut guard) => match guard.next() {
                Some(step) => Some(step),
                None => {
                    return json_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error": "fake-provider script exhausted"}),
                    );
                }
            },
            Err(_) => {
                return json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error": "fake-provider script lock poisoned"}),
                );
            }
        },
        _ => None,
    };
    let scripted = match scripted {
        Some(step) if step["kind"] == "hold" => Some(wait_for_release(&step).await),
        other => other,
    };
    let streaming_error = scripted
        .as_ref()
        .is_some_and(|step| step["kind"] == "stream_error");
    let error_step = scripted.clone();

    if let Some(expected) = scripted.as_ref().and_then(|step| step.get("expectHeaders"))
        && !expected.as_object().is_some_and(|headers| {
            headers.iter().all(|(name, value)| {
                head.headers
                    .get(name)
                    .is_some_and(|actual| value.as_str().is_some_and(|expected| actual == expected))
            })
        })
    {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"error": "unexpected provider request headers"}),
        );
    }
    let (text, call) = match scripted {
        Some(step) => match scripted_reply(&step, request_id) {
            Ok(reply) => reply,
            Err(response) => return response,
        },
        None => {
            let prompt = response_text(body);
            let text = structured_text(body, &prompt).unwrap_or(prompt);
            let call = tool_call(body, request_id, &text);
            (text, call)
        }
    };

    if path.ends_with(":generateContent") {
        json_response(StatusCode::OK, gemini_object(&text))
    } else if path.ends_with("/messages") {
        let latest = body["messages"]
            .as_array()
            .and_then(|messages| {
                messages
                    .iter()
                    .rev()
                    .find(|message| message["role"] == "user")
            })
            .and_then(|message| message["content"].as_array())
            .and_then(|parts| parts.iter().rev().find_map(|part| part["text"].as_str()));
        if body["stream"] == true && state.script.is_some() {
            messages_stream(body, request_id, &text, call.as_ref(), false)
        } else if body["stream"] == true && canonical_json(body).contains("[anthropic-task-tool]") {
            let mut call = tool_call(body, request_id, latest.unwrap_or_default());
            if let Some(call) = &mut call {
                call["id"] = json!(format!("toolu_{request_id}"));
            }
            let answer = if call.is_some() {
                latest.and_then(anthropic_mixed_text).unwrap_or("")
            } else {
                "oracle:Task update recorded."
            };
            messages_stream(
                body,
                request_id,
                answer,
                call.as_ref(),
                latest.is_some_and(anthropic_tool_first),
            )
        } else if body["stream"] == true
            && let Some(prompt) = latest.filter(|text| text.contains("[anthropic-sse]"))
        {
            let answer = format!("oracle:{prompt}");
            messages_stream(body, request_id, &answer, None, false)
        } else {
            json_response(StatusCode::OK, message_object(body, request_id, &text))
        }
    } else if path.ends_with("/responses") {
        if body["stream"] == true {
            sse_response(responses_stream(body, request_id, &text, call.as_ref()))
        } else {
            json_response(
                StatusCode::OK,
                response_object(body, request_id, &text, call.as_ref()),
            )
        }
    } else if path.ends_with("/chat/completions") {
        if body["stream"] == true {
            if streaming_error {
                let Some(step) = error_step.as_ref() else {
                    return json_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error":"missing error step"}),
                    );
                };
                sse_response(chat_error_stream(body, request_id, step))
            } else {
                sse_response(chat_stream(body, request_id, &text, call.as_ref()))
            }
        } else {
            json_response(
                StatusCode::OK,
                chat_completion(body, request_id, &text, call.as_ref()),
            )
        }
    } else {
        json_response(
            StatusCode::NOT_FOUND,
            json!({"error": format!("unsupported fake-provider path: {path}")}),
        )
    }
}

async fn append_entry(path: impl AsRef<std::path::Path>, entry: Value) -> std::io::Result<()> {
    append_line(path, format!("{entry}")).await
}

async fn append_line(path: impl AsRef<std::path::Path>, line: String) -> std::io::Result<()> {
    OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
        .await?
        .write_all(format!("{line}\n").as_bytes())
        .await
}

fn tls_host_matches(host: Option<&str>, server_name: &str) -> bool {
    matches!(
        server_name,
        "api.openai.com" | "api.anthropic.com" | "provider.test"
    ) && host == Some(server_name)
}

async fn tls_request(
    app: Router,
    server_name: String,
    log_path: PathBuf,
    request: Request<hyper::body::Incoming>,
) -> Result<Response, std::convert::Infallible> {
    let header = |name: &str| request.headers().get(name).and_then(|v| v.to_str().ok());
    if !tls_host_matches(header("host"), &server_name) {
        return Ok(StatusCode::MISDIRECTED_REQUEST.into_response());
    }
    if request.method() == axum::http::Method::POST {
        let mut entry = json!({"host":server_name, "path":request.uri().to_string()});
        for (name, field) in [
            ("authorization", "authorization"),
            ("x-api-key", "apiKey"),
            ("anthropic-version", "anthropicVersion"),
        ] {
            if let Some(value) = header(name) {
                entry[field] = value.into();
            }
        }
        if let Err(error) = append_entry(&log_path, entry).await {
            return Ok((StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response());
        }
    }
    app.oneshot(request).await
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn multipart_parts(content_type: &str, body: &[u8]) -> Vec<SpeechPart> {
    let boundary = content_type.split(';').find_map(|parameter| {
        let (name, value) = parameter.trim().split_once('=')?;
        name.eq_ignore_ascii_case("boundary")
            .then(|| value.trim().trim_matches('"'))
    });
    let Some(boundary) = boundary.filter(|value| !value.is_empty()) else {
        return Vec::new();
    };
    let delimiter = format!("--{boundary}");
    let delimiters = body
        .windows(delimiter.len())
        .enumerate()
        .filter_map(|(index, window)| (window == delimiter.as_bytes()).then_some(index))
        .collect::<Vec<_>>();
    delimiters
        .windows(2)
        .filter_map(|pair| {
            let start = pair[0] + delimiter.len();
            let mut section = body.get(start..pair[1])?;
            section = section.strip_prefix(b"\r\n").unwrap_or(section);
            let header_end = find_bytes(section, b"\r\n\r\n")?;
            let headers = std::str::from_utf8(section.get(..header_end)?).ok()?;
            let disposition = headers.lines().next()?;
            let mut value = section.get(header_end + 4..)?;
            value = value.strip_suffix(b"\r\n").unwrap_or(value);
            let name = disposition
                .split(';')
                .find_map(|field| field.trim().strip_prefix("name=\"")?.strip_suffix('"'));
            let filename = disposition
                .split(';')
                .find_map(|field| field.trim().strip_prefix("filename=\"")?.strip_suffix('"'));
            let name = name.map(str::to_owned);
            if let Some(filename) = filename {
                let digest = Sha1::digest(value);
                let sha1 = digest
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<String>();
                Some(SpeechPart {
                    name,
                    value: None,
                    filename: Some(filename.to_owned()),
                    length: Some(value.len()),
                    sha1: Some(sha1),
                })
            } else {
                let value = value
                    .iter()
                    .map(|byte| char::from(*byte))
                    .collect::<String>();
                Some(SpeechPart {
                    name,
                    value: Some(value),
                    filename: None,
                    length: None,
                    sha1: None,
                })
            }
        })
        .collect()
}

async fn speech_request(State(state): State<SpeechState>, request: Request) -> Response {
    let (head, body) = request.into_parts();
    let path = head.uri.path();
    if path == "/health" {
        return (StatusCode::OK, "ok").into_response();
    }
    let content_type = head
        .headers
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    let body = match to_bytes(body, MAX_BODY).await {
        Ok(body) => body,
        Err(error) => return (StatusCode::BAD_REQUEST, error.to_string()).into_response(),
    };
    let parts = multipart_parts(content_type, &body);
    if let Some(log_path) = state.log_path.as_deref() {
        let header = |name: &str| head.headers.get(name).and_then(|value| value.to_str().ok());
        let path = head.uri.to_string();
        let entry = SpeechLogEntry {
            method: head.method.as_str(),
            path: &path,
            authorization: header("authorization"),
            user_agent: header("user-agent"),
            content_type,
            parts: &parts,
        };
        let serialized = match serde_json::to_string(&entry) {
            Ok(serialized) => serialized,
            Err(error) => {
                return (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response();
            }
        };
        if let Err(error) = append_line(log_path, serialized).await {
            return (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response();
        }
    }
    let model = parts
        .iter()
        .find(|part| part.name.as_deref() == Some("model"))
        .and_then(|part| part.value.as_deref())
        .unwrap_or_default();
    let (status, body) = match (path, model) {
        ("/v1/audio/transcriptions", "gpt-4o-transcribe") => (
            StatusCode::UNAUTHORIZED,
            json!({"error":{"message":"Incorrect API key provided","type":"invalid_request_error","code":"invalid_api_key"}}),
        ),
        ("/v1/audio/transcriptions", "gpt-4o-mini-transcribe") => (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":{"message":"internal server error"}}),
        ),
        ("/v1/audio/transcriptions", _) => {
            (StatusCode::OK, json!({"text":"  fixture transcript  "}))
        }
        _ => (
            StatusCode::NOT_FOUND,
            json!({"error":"unsupported fake speech path"}),
        ),
    };
    (status, Json(body)).into_response()
}

async fn serve_speech() -> Result<(), Box<dyn std::error::Error>> {
    let port = env::var("FAKE_SPEECH_PORT")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(4133);
    let state = SpeechState {
        log_path: env::var("FAKE_SPEECH_LOG").ok(),
    };
    let app = Router::new()
        .route("/health", get(|| async { "ok" }))
        .fallback(speech_request)
        .with_state(state);
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = tokio::net::TcpListener::bind(addr).await?;
    println!("fake speech provider listening on {addr}");
    Ok(axum::serve(listener, app).await?)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    if env::args().nth(1).as_deref() == Some("speech") {
        return serve_speech().await;
    }
    let port: u16 = env::var("FAKE_PROVIDER_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(4131);
    let log_path = env::var("FAKE_PROVIDER_LOG").ok();

    let script = match env::var_os("FAKE_PROVIDER_SCRIPT") {
        Some(path) => {
            let steps: Vec<Value> = serde_json::from_slice(&std::fs::read(path)?)?;
            Some(Arc::new(Mutex::new(steps.into_iter())))
        }
        None => None,
    };
    let state = ProviderState { log_path, script };
    let app = Router::new()
        .route("/health", get(|| async { "ok" }))
        .fallback(handle_request)
        .with_state(state);

    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = tokio::net::TcpListener::bind(addr).await?;
    println!("fake-provider listening on {addr}");
    let (cert, key, log_path) = match (
        env::var_os("FAKE_PROVIDER_TLS_CERT"),
        env::var_os("FAKE_PROVIDER_TLS_KEY"),
        env::var_os("FAKE_PROVIDER_TLS_LOG"),
    ) {
        (None, None, None) => return Ok(axum::serve(listener, app).await?),
        (Some(cert), Some(key), Some(log)) => (cert, key, PathBuf::from(log)),
        _ => return Err("TLS requires a certificate, key and capture log".into()),
    };
    let config = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(
            CertificateDer::pem_file_iter(cert)?.collect::<Result<_, _>>()?,
            PrivateKeyDer::from_pem_file(key)?,
        )?;
    let acceptor = TlsAcceptor::from(Arc::new(config));
    loop {
        let (socket, _) = listener.accept().await?;
        let (acceptor, app, log_path) = (acceptor.clone(), app.clone(), log_path.clone());
        tokio::spawn(async move {
            let stream = match acceptor.accept(socket).await {
                Ok(stream) => stream,
                Err(error) => return eprintln!("TLS handshake failed: {error}"),
            };
            let name = stream
                .get_ref()
                .1
                .server_name()
                .unwrap_or_default()
                .to_owned();
            let service = hyper::service::service_fn(move |request| {
                tls_request(app.clone(), name.clone(), log_path.clone(), request)
            });
            if let Err(error) = hyper::server::conn::http1::Builder::new()
                .serve_connection(hyper_util::rt::TokioIo::new(stream), service)
                .await
            {
                eprintln!("HTTPS request failed: {error}");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{multipart_parts, tls_host_matches};

    #[test]
    fn speech_multipart_parts_match_the_recorded_file_metadata() {
        let body = [
            b"--boundary\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\nwhisper-1\r\n".as_slice(),
            b"--boundary\r\nContent-Disposition: form-data; name=\"file\"; filename=\"audio.ogg\"\r\nContent-Type: application/octet-stream\r\n\r\n".as_slice(),
            b"\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\x01\r\n--boundary--\r\n".as_slice(),
        ]
        .concat();
        let parts = multipart_parts("multipart/form-data; boundary=\"boundary\"", &body);
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].name.as_deref(), Some("model"));
        assert_eq!(parts[0].value.as_deref(), Some("whisper-1"));
        assert_eq!(parts[1].name.as_deref(), Some("file"));
        assert_eq!(parts[1].filename.as_deref(), Some("audio.ogg"));
        assert_eq!(parts[1].length, Some(12));
        assert_eq!(
            parts[1].sha1.as_deref(),
            Some("5d14db2ad2a98b19684056f10ad4c76f4a3b876d")
        );
        assert_eq!(
            serde_json::to_string(&parts).ok().as_deref(),
            Some(
                r#"[{"name":"model","value":"whisper-1"},{"name":"file","filename":"audio.ogg","length":12,"sha1":"5d14db2ad2a98b19684056f10ad4c76f4a3b876d"}]"#
            )
        );
    }

    #[test]
    fn tls_requires_matching_allowlisted_host_and_server_name() {
        for host in ["api.openai.com", "api.anthropic.com", "provider.test"] {
            assert!(tls_host_matches(Some(host), host));
        }
        assert!(!tls_host_matches(Some("api.openai.com"), "provider.test"));
        assert!(!tls_host_matches(Some("unknown.test"), "unknown.test"));
        assert!(!tls_host_matches(None, "provider.test"));
    }
}
