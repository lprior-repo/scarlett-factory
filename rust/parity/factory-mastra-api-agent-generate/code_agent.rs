//! Code-agent stream error replay (ObservationalMemory thread-id failure).
use super::STABLE_UUID;
use super::request::Turn;
use super::stream_events::{message_split, sse_response};
use axum::http::HeaderMap;
use axum::response::Response;
use serde_json::json;

pub(super) const CODE_AGENT_STREAM_CAUSE: &str = "ObservationalMemory (scope: 'thread') requires a threadId, but none was found in RequestContext or MessageList. Ensure the agent is configured with Memory and a valid threadId is provided.";

pub(super) fn code_agent_stream_error(turns: &[Turn<'_>], headers: &HeaderMap) -> Response {
    let events = [
        json!({"type":"start","runId":STABLE_UUID,"from":"AGENT","payload":{"id":"code-agent","messageId":STABLE_UUID}}),
        json!({"type":"error","runId":STABLE_UUID,"from":"AGENT","payload":{"error":{"message":format!("Processor workflow code-agent-input-processor failed with status: failed — {CODE_AGENT_STREAM_CAUSE}; step processor:observational-memory: {CODE_AGENT_STREAM_CAUSE}"),"domain":"AGENT","category":"USER","code":"PROCESSOR_WORKFLOW_FAILED","details":{},"cause":{"message":CODE_AGENT_STREAM_CAUSE,"domain":"MASTRA_MEMORY","category":"USER","code":"OBSERVATIONAL_MEMORY_THREAD_ID_REQUIRED","details":{"status":400}}}}}),
        json!({"type":"step-finish","runId":STABLE_UUID,"from":"AGENT","payload":{"messageId":STABLE_UUID,"stepResult":{"reason":"error","isContinued":false,"warnings":[]},"metadata":{},"output":{"text":"","toolCalls":[],"usage":{"inputTokens":0,"outputTokens":0,"totalTokens":0},"steps":[]},"messages":message_split(turns)}}),
    ];
    sse_response(&events, false, headers)
}
