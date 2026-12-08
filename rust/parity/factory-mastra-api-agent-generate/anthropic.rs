//! Anthropic Messages generate and stream result builders.
use super::completion::provider_headers;
use super::request::{Turn, stored_message, turn_messages};
use super::usage::anthropic_usage;
use super::{ANTHROPIC_FALLBACK_MAX_OUTPUT_TOKENS, STABLE_UUID, native_raw_json};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use serde_json::{Value, json};

pub(super) fn anthropic_text(response: &Value) -> String {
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

pub(super) fn anthropic_provider_metadata(response: &Value) -> Value {
    json!({"anthropic":{
        "usage":response["usage"],
        "cacheCreationInputTokens":response["usage"]["cache_creation_input_tokens"],
        "stopSequence":response["stop_sequence"],
        "iterations":response["usage"]["iterations"],
        "container":response["container"],
        "contextManagement":response["context_management"]
    }})
}

pub(super) fn anthropic_stream_response(bytes: &[u8]) -> Value {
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

/// Anthropic Messages request body. `system` holds the system text parts; turns
/// with the same role are merged into one message.
pub(super) fn anthropic_request(
    model_id: &str,
    mut system: Vec<Value>,
    turns: &[Turn<'_>],
) -> Value {
    let max_tokens =
        super::super::factory_mastra_model_dispatch::anthropic_max_output_tokens(model_id)
            .unwrap_or(ANTHROPIC_FALLBACK_MAX_OUTPUT_TOKENS);
    let mut messages: Vec<(&str, Vec<Value>)> = Vec::new();
    for turn in turns {
        let part = json!({"type":"text","text":turn.text()});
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
    json!({"model":model_id,"max_tokens":max_tokens,"system":system,"messages":messages})
}

/// Warnings Mastra attaches when the model's output cap is not in its table.
pub(super) fn anthropic_warnings(model_id: &str) -> Value {
    if super::super::factory_mastra_model_dispatch::anthropic_max_output_tokens(model_id).is_some()
    {
        return json!([]);
    }
    json!([{
        "type":"compatibility",
        "feature":"maxOutputTokens",
        "details":format!(
            "The model \"{model_id}\" is unknown. The max output tokens have been limited to {ANTHROPIC_FALLBACK_MAX_OUTPUT_TOKENS}. Set maxOutputTokens explicitly to override this limit."
        )
    }])
}

pub(super) fn anthropic_generate_body(
    model_id: &str,
    request: &Value,
    turns: &[Turn<'_>],
    provider_response: &Value,
    response_headers: &HeaderMap,
) -> Value {
    let text = anthropic_text(provider_response);
    let response_id = provider_response["id"].as_str().unwrap_or_default();
    let timestamp = chrono::Utc::now().timestamp_millis();
    let created_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let usage = anthropic_usage(provider_response);
    let warnings = anthropic_warnings(model_id);
    let model_meta = json!({"modelId":model_id,"modelVersion":"v2","modelProvider":"anthropic"});
    let provider_meta = anthropic_provider_metadata(provider_response);
    let request_data = json!({"body":request});
    let prior = turns
        .iter()
        .rev()
        .find(|turn| turn.role != "system")
        .filter(|turn| turn.role == "assistant")
        .and_then(|turn| turn.parts.first().copied());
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
        .map(|turn| stored_message(turn.role, &turn.parts, timestamp - 1))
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
    json!({
        "files":[],"finishReason":"stop","messages":messages,
        "providerMetadata":provider_meta,"reasoning":[],"rememberedMessages":[],
        "request":request_data,"response":response_data,"runId":STABLE_UUID,"sources":[],
        "steps":[step],"text":text,"toolCalls":[],"toolResults":[],"totalUsage":usage,
        "usedFallbackValue":false,"usage":usage,"warnings":warnings
    })
}

pub(super) fn anthropic_stream_result(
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
