use super::native_raw_json;
use super::request::Turn;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use serde_json::{Value, json};

pub(super) const CODE_AGENT_STREAM_CAUSE: &str = "The code agent requires memory with a valid threadId. Configure memory for the agent and provide a threadId.";

pub(super) fn code_agent_stream_error(
    turns: &[Turn<'_>],
    run_id: &str,
    headers: &HeaderMap,
) -> Response {
    let message_id = uuid::Uuid::new_v4().to_string();
    let messages: Vec<Value> = turns
        .iter()
        .filter(|turn| turn.role != "system")
        .map(|turn| {
            json!({
                "role": turn.role,
                "content": [{"type": "text", "text": turn.text()}]
            })
        })
        .collect();
    let events = [
        json!({"type":"start","runId":run_id,"from":"AGENT","payload":{"id":"code-agent","messageId":message_id}}),
        json!({
            "type": "error",
            "runId": run_id,
            "from": "AGENT",
            "payload": {
                "error": {
                    "message": CODE_AGENT_STREAM_CAUSE,
                    "domain": "AGENT",
                    "category": "USER",
                    "code": "MEMORY_THREAD_ID_REQUIRED",
                    "details": {},
                    "cause": {
                        "message": CODE_AGENT_STREAM_CAUSE,
                        "domain": "AGENT",
                        "category": "USER",
                        "code": "THREAD_ID_REQUIRED",
                        "details": {"status": 400}
                    }
                }
            }
        }),
        json!({"type":"step-finish","runId":run_id,"from":"AGENT","payload":{"messageId":message_id,"stepResult":{"reason":"error","isContinued":false,"warnings":[]},"metadata":{},"output":{"text":"","toolCalls":[],"usage":{"inputTokens":0,"outputTokens":0,"totalTokens":0},"steps":[]},"messages":{"all":messages,"user":messages,"nonUser":[]}}}),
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
