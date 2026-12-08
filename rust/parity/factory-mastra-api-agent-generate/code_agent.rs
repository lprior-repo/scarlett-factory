//! Code-agent stream error replay (ObservationalMemory thread-id failure).
use super::request::Turn;
use super::{STABLE_UUID, native_raw_json};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use serde_json::{Value, json};

pub(super) const CODE_AGENT_STREAM_CAUSE: &str = "ObservationalMemory (scope: 'thread') requires a threadId, but none was found in RequestContext or MessageList. Ensure the agent is configured with Memory and a valid threadId is provided.";

pub(super) fn code_agent_stream_error(turns: &[Turn<'_>], headers: &HeaderMap) -> Response {
    let timestamp = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let messages: Vec<Value> = turns.iter().filter(|turn| turn.role != "system").map(|turn| json!({"role":turn.role,"content":[{"type":"text","text":turn.text(),"providerOptions":{"mastra":{"createdAt":timestamp}}}]})).collect();
    let events = [
        json!({"type":"start","runId":STABLE_UUID,"from":"AGENT","payload":{"id":"code-agent","messageId":STABLE_UUID}}),
        json!({"type":"error","runId":STABLE_UUID,"from":"AGENT","payload":{"error":{"message":format!("Processor workflow code-agent-input-processor failed with status: failed — {CODE_AGENT_STREAM_CAUSE}; step processor:observational-memory: {CODE_AGENT_STREAM_CAUSE}"),"domain":"AGENT","category":"USER","code":"PROCESSOR_WORKFLOW_FAILED","details":{},"cause":{"message":CODE_AGENT_STREAM_CAUSE,"domain":"MASTRA_MEMORY","category":"USER","code":"OBSERVATIONAL_MEMORY_THREAD_ID_REQUIRED","details":{"status":400}}}}}),
        json!({"type":"step-finish","runId":STABLE_UUID,"from":"AGENT","payload":{"messageId":STABLE_UUID,"stepResult":{"reason":"error","isContinued":false,"warnings":[]},"metadata":{},"output":{"text":"","toolCalls":[],"usage":{"inputTokens":0,"outputTokens":0,"totalTokens":0},"steps":[]},"messages":{"all":messages.clone(),"user":messages,"nonUser":[]}}}),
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
