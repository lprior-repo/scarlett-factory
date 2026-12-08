//! OpenAI Responses generate and stream result builders.
use super::completion::provider_headers;
use super::request::{Turn, stored_message};
use super::stream::StreamContext;
use super::usage::usage;
use super::{STABLE_UUID, native_json};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};

pub(in super::super) fn output_text(response: &Value) -> Option<&str> {
    response["output"].as_array()?.iter().find_map(|item| {
        item["content"].as_array()?.iter().find_map(|part| {
            (part["type"] == "output_text")
                .then(|| part["text"].as_str())
                .flatten()
        })
    })
}

pub(super) fn generate_result(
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

pub(super) fn stream_payload(ctx: &StreamContext, provider_response: &Value) -> Value {
    let text = output_text(provider_response).unwrap_or_default();
    let response_id = provider_response["id"].as_str().unwrap_or_default();
    let item_id = provider_response["output"][0]["id"]
        .as_str()
        .unwrap_or_default();
    let usage = usage(provider_response);
    let provider_metadata = json!({"openai":{"responseId":response_id}});
    let model_metadata =
        json!({"modelId":ctx.model_id,"modelVersion":"v2","modelProvider":"openai"});
    let content = json!({
        "type":"text",
        "text":text,
        "providerOptions":{"openai":{"itemId":item_id},"mastra":{"createdAt":ctx.timestamp}}
    });
    let response_message = json!({"role":"assistant","content":[content.clone()]});
    let response_data = json!({
        "id":response_id,
        "timestamp":ctx.timestamp_string,
        "modelId":ctx.model_id,
        "headers":ctx.provider_headers,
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
    let assistant_message = json!({
        "role":"assistant",
        "content":[content.clone()]
    });
    let mut all_messages = ctx.input_messages.clone();
    all_messages.push(assistant_message.clone());
    let messages = json!({
        "all":all_messages,
        "user":ctx.input_messages,
        "nonUser":[assistant_message]
    });
    let metadata = json!({
        "providerMetadata":provider_metadata,
        "id":response_id,
        "timestamp":ctx.timestamp_string,
        "modelId":ctx.model_id,
        "headers":ctx.provider_headers,
        "modelMetadata":model_metadata
    });
    json!({
        "messageId":STABLE_UUID,
        "stepResult":{"reason":"stop","isContinued":false},
        "metadata":metadata,
        "output":output,
        "messages":messages,
        "processorRetryCount":0
    })
}
