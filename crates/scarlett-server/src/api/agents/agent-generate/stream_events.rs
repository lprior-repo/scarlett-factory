use super::native_raw_json;
use super::request::Turn;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use serde_json::{Value, json};

pub(super) fn message_split(turns: &[Turn<'_>]) -> Value {
    let timestamp = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let messages: Vec<Value> = turns
        .iter()
        .filter(|turn| turn.role != "system")
        .map(|turn| {
            let mut message = json!({"role":turn.role,"content":[{"type":"text","text":turn.text(),"providerOptions":{"scarlett":{"createdAt":timestamp}}}]});
            if let Some(metadata) = turn.metadata {
                message["metadata"] = metadata.clone();
            }
            message
        })
        .collect();
    json!({"all":messages,"user":messages,"nonUser":[]})
}

pub(super) fn sse_response(events: &[Value], done: bool, headers: &HeaderMap) -> Response {
    let mut body = String::new();
    for event in events {
        body.push_str("data: ");
        body.push_str(&serde_json::to_string(event).unwrap_or_default());
        body.push_str("\n\n");
    }
    if done {
        body.push_str("data: [DONE]\n\n");
    }
    let mut response = native_raw_json(StatusCode::OK, body, headers);
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    response
}

pub(super) fn missing_key_stream_error(
    turns: &[Turn<'_>],
    agent_id: &str,
    provider: &str,
    model_id: &str,
    message: &str,
    run_id: &str,
    headers: &HeaderMap,
) -> Response {
    let timestamp = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let message_id = uuid::Uuid::new_v4().to_string();
    let metadata = json!({"id":message_id,"modelId":model_id,"modelMetadata":{"modelId":model_id,"modelProvider":provider,"modelVersion":"v2"},"modelProvider":provider,"modelVersion":"v2","timestamp":timestamp});
    let output = json!({"steps":[{"content":[],"finishReason":"error","response":{"id":message_id,"messages":[],"modelId":model_id,"modelProvider":provider,"modelVersion":"v2","timestamp":timestamp},"usage":{},"warnings":[]}],"text":"","toolCalls":[],"usage":{}});
    let step_result = json!({"isContinued":false,"reason":"error"});
    let messages = message_split(turns);
    let events = [
        json!({"type":"start","runId":run_id,"from":"AGENT","payload":{"id":agent_id,"messageId":message_id}}),
        json!({"type":"step-start","runId":run_id,"from":"AGENT","payload":{"messageId":message_id,"modelId":model_id,"provider":provider,"request":{},"startedAt":timestamp,"warnings":[]}}),
        json!({"type":"error","runId":run_id,"from":"AGENT","payload":{"error":{"message":message,"name":"Error"},"type":"error"}}),
        json!({"type":"step-finish","runId":run_id,"from":"AGENT","payload":{"messageId":message_id,"metadata":metadata,"output":output,"processorRetryCount":0,"stepResult":step_result,"messages":messages}}),
        json!({"type":"finish","runId":run_id,"from":"AGENT","payload":{"messageId":message_id,"metadata":metadata,"output":output,"processorRetryCount":0,"stepResult":step_result,"stopCause":"model_finished","messages":messages}}),
    ];
    sse_response(&events, true, headers)
}
