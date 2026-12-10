//! OpenAI Responses generate and stream result builders.
use super::completion::provider_headers;
use super::request::{Turn, stored_message, turn_messages};
use super::usage::usage;
use super::{STABLE_UUID, native_json, native_raw_json};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use serde_json::{Value, json};

pub(super) fn stream_response(bytes: &[u8]) -> Option<Value> {
    std::str::from_utf8(bytes)
        .ok()?
        .split("\n\n")
        .filter_map(|frame| frame.lines().find_map(|line| line.strip_prefix("data: ")))
        .filter(|data| *data != "[DONE]")
        .filter_map(|data| serde_json::from_str::<Value>(data).ok())
        .find(|event| event["type"] == "response.completed")
        .and_then(|event| event.get("response").cloned())
}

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
    native_json(
        StatusCode::OK,
        generate_body(
            model_id,
            request,
            turns,
            provider_response,
            response_headers,
        ),
        headers,
    )
}

/// The OpenAI generate reply body, also used for memory replies that are not stored.
pub(super) fn generate_body(
    model_id: &str,
    request: &Value,
    turns: &[Turn<'_>],
    provider_response: &Value,
    response_headers: &HeaderMap,
) -> Value {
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
        .map(|turn| stored_message(turn.role, &turn.parts, timestamp - 1))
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
    body
}

pub(super) fn stream_result(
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_only_completed_responses_stream_event() {
        let body = b"event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_test\"}}\n\ndata: [DONE]\n\n";
        assert_eq!(stream_response(body), Some(json!({"id":"resp_test"})));
    }
}
