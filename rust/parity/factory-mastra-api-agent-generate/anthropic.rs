//! Anthropic Messages generate and stream result builders.
use super::completion::provider_headers;
use super::request::{Turn, stored_message};
use super::stream::StreamContext;
use super::usage::anthropic_usage;
use super::{ANTHROPIC_FALLBACK_MAX_OUTPUT_TOKENS, STABLE_UUID, native_json};
use axum::http::{HeaderMap, StatusCode};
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

pub(super) fn anthropic_generate_result(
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
    let warnings = if super::super::factory_mastra_model_dispatch::anthropic_max_output_tokens(
        model_id,
    )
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

pub(super) fn anthropic_stream_payload(
    ctx: &StreamContext,
    provider_response: &Value,
    text: &str,
) -> Value {
    let response_id = provider_response["id"].as_str().unwrap_or(STABLE_UUID);
    let usage = anthropic_usage(provider_response);
    let model_metadata =
        json!({"modelId":ctx.model_id,"modelVersion":"v2","modelProvider":"anthropic"});
    let content: Vec<Value> = if text.is_empty() {
        Vec::new()
    } else {
        vec![
            json!({"type":"text","text":text,"providerOptions":{"mastra":{"createdAt":ctx.timestamp}}}),
        ]
    };
    let assistant_messages: Vec<Value> = if content.is_empty() {
        Vec::new()
    } else {
        vec![json!({"role":"assistant","content":content})]
    };
    let response_data = json!({
        "id":response_id,
        "timestamp":ctx.timestamp_string,
        "modelId":ctx.model_id,
        "modelVersion":"v2",
        "modelProvider":"anthropic",
        "headers":ctx.provider_headers,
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
    let all_messages: Vec<Value> = ctx
        .input_messages
        .iter()
        .cloned()
        .chain(assistant_messages.iter().cloned())
        .collect();
    let messages = json!({
        "all":all_messages,
        "user":ctx.input_messages,
        "nonUser":assistant_messages
    });
    let metadata = json!({
        "id":response_id,
        "timestamp":ctx.timestamp_string,
        "modelId":ctx.model_id,
        "modelVersion":"v2",
        "modelProvider":"anthropic",
        "headers":ctx.provider_headers,
        "modelMetadata":model_metadata
    });
    json!({
        "messageId":STABLE_UUID,
        "stepResult":{"isContinued":false},
        "metadata":metadata,
        "output":output,
        "messages":messages,
        "processorRetryCount":0
    })
}
