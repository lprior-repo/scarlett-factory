#[path = "common/mod.rs"]
mod common;

use common::{TestResult, ensure_eq, load_fixture};
use scarlett_runtime::stream::event::{ControllerEvent, StreamError, decode, may_change_run};
use scarlett_runtime::stream::sse::SseDecoder;
use scarlett_runtime::stream::transcript::{RunTranscript, Terminal};
use serde_json::{Value, json};

fn s(text: &str) -> String {
    text.to_owned()
}

fn stream(records: &[Value]) -> Result<Vec<ControllerEvent>, StreamError> {
    let mut decoder = SseDecoder::new();
    let mut events = Vec::new();
    for record in records {
        let payloads = decoder.push(format!("data: {record}\n\n").as_bytes());
        for payload in payloads {
            events.push(decode(&payload)?);
        }
    }
    Ok(events)
}

#[test]
fn captured_events_decode_to_their_typed_projection() -> TestResult {
    let records = load_fixture("controller-events.jsonl")?;
    let events = stream(&records)?;
    let expected = vec![
        ControllerEvent::MessageStart {
            id: s("msg-99"),
            role: s("assistant"),
        },
        ControllerEvent::TextDelta {
            id: s("msg-99"),
            delta: s("Hel"),
        },
        part_at("msg-99", 1),
        ControllerEvent::ReasoningDelta {
            id: s("msg-99"),
            index: 1,
            delta: s("think"),
        },
        other("tool_input_start"),
        other("tool_input_delta"),
        other("tool_input_end"),
        part_at("msg-99", 2),
        ControllerEvent::ToolStart {
            tool_call_id: s("call-1"),
            tool_name: s("view"),
            args: json!({ "path": "a.txt" }),
        },
        part_at("msg-99", 2),
        ControllerEvent::ToolEnd {
            tool_call_id: s("call-1"),
            result: json!("contents"),
            is_error: false,
            denied: false,
        },
        part_at("msg-99", 3),
        ControllerEvent::ToolStart {
            tool_call_id: s("call-2"),
            tool_name: s("write_file"),
            args: json!({ "path": "b.txt" }),
        },
        part_at("msg-99", 3),
        ControllerEvent::ToolEnd {
            tool_call_id: s("call-2"),
            result: json!("disk full"),
            is_error: true,
            denied: false,
        },
        part_at("msg-99", 4),
        ControllerEvent::ToolEnd {
            tool_call_id: s("call-3"),
            result: json!("nope"),
            is_error: false,
            denied: true,
        },
        ControllerEvent::MessageStart {
            id: s("m"),
            role: s("assistant"),
        },
        ControllerEvent::ToolStart {
            tool_call_id: s("c1"),
            tool_name: s("view"),
            args: json!({ "path": "x" }),
        },
        ControllerEvent::ToolSuspended {
            tool_call_id: s("c1"),
        },
        ControllerEvent::AgentEnd {
            reason: Some(s("suspended")),
        },
        ControllerEvent::ToolSuspensionCancelled {
            tool_call_id: s("c1"),
        },
        ControllerEvent::AgentEnd {
            reason: Some(s("complete")),
        },
    ];
    let shape = events
        .iter()
        .filter(|event| !matches!(event, ControllerEvent::DisplayStateChanged))
        .map(|event| match event {
            ControllerEvent::MessagePart { id, index, .. } => part_at(id, *index),
            other => other.clone(),
        })
        .collect::<Vec<_>>();
    ensure_eq("typed projection", &shape, &expected)?;
    let captured_parts = records
        .iter()
        .filter(|record| record["event"]["type"] == "part")
        .map(|record| record["event"]["part"].clone())
        .collect::<Vec<_>>();
    let decoded_parts = events
        .iter()
        .filter_map(|event| match event {
            ControllerEvent::MessagePart { part, .. } => Some(part.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    ensure_eq("message parts verbatim", &decoded_parts, &captured_parts)
}

fn other(event_type: &str) -> ControllerEvent {
    ControllerEvent::Other {
        event_type: s(event_type),
    }
}

fn part_at(id: &str, index: u64) -> ControllerEvent {
    ControllerEvent::MessagePart {
        id: s(id),
        index,
        part: Value::Null,
    }
}

#[test]
fn malformed_and_unknown_events_decode_without_breaking_the_stream() -> TestResult {
    let malformed = vec![
        json!({ "type": "tool_start", "toolCallId": 7, "toolName": "view" }),
        json!({ "type": "tool_start", "toolCallId": "c" }),
        json!({ "type": "tool_end", "toolCallId": "c", "isError": "yes" }),
        json!({ "type": "tool_end", "toolCallId": "c" }),
        json!({ "type": "tool_suspended" }),
        json!({ "type": "tool_suspension_cancelled", "toolCallId": null }),
        json!({ "type": "message_update", "id": "m", "event": { "type": "reasoning-delta", "delta": "x" } }),
        json!({ "type": "message_update", "id": "m", "event": { "type": "part", "index": -1, "part": {} } }),
        json!({ "type": "message_update", "id": "m", "event": { "type": "part", "index": 1 } }),
        json!({ "type": "agent_end", "reason": 7 }),
        json!({}),
        json!({ "type": 3 }),
        json!("not an object"),
    ];
    for payload in &malformed {
        ensure_eq(
            "malformed",
            &decode(payload)
                .err()
                .is_some_and(|error| matches!(error, StreamError::Malformed(_))),
            &true,
        )?;
    }

    let unknown = vec![
        json!({ "type": "tool_input_start", "toolCallId": "c", "toolName": "view" }),
        json!({ "type": "tool_approval_required", "toolCallId": "c" }),
        json!({ "type": "tool_update", "toolCallId": "c", "partialResult": "half" }),
        json!({ "type": "shell_output", "toolCallId": "c", "output": "x", "stream": "stdout" }),
        json!({ "type": "command_exit", "toolCallId": "c", "exitCode": 0, "success": true }),
        json!({ "type": "subagent_tool_start", "toolCallId": "c" }),
        json!({ "type": "brand_new_upstream_event", "anything": [1, 2] }),
    ];
    for payload in &unknown {
        let event = decode(payload)?;
        ensure_eq(
            "unknown kept by name",
            &event,
            &ControllerEvent::Other {
                event_type: payload["type"].as_str().unwrap_or_default().to_owned(),
            },
        )?;
        ensure_eq(
            "unknown does not touch the feed",
            &may_change_run(&event),
            &false,
        )?;
    }
    ensure_eq(
        "unrecognised message_update kind keeps its id",
        &decode(&json!({ "type": "message_update", "id": "m", "event": { "type": "brand-new" } })),
        &Ok(ControllerEvent::MessageUpdate { id: s("m") }),
    )?;

    ensure_eq(
        "absent reason still decodes",
        &decode(&json!({ "type": "agent_end" })),
        &Ok(ControllerEvent::AgentEnd { reason: None }),
    )?;
    ensure_eq(
        "absent args is null",
        &decode(&json!({ "type": "tool_start", "toolCallId": "c", "toolName": "view" })),
        &Ok(ControllerEvent::ToolStart {
            tool_call_id: s("c"),
            tool_name: s("view"),
            args: Value::Null,
        }),
    )?;
    ensure_eq(
        "absent result is null",
        &decode(&json!({ "type": "tool_end", "toolCallId": "c", "isError": false })),
        &Ok(ControllerEvent::ToolEnd {
            tool_call_id: s("c"),
            result: Value::Null,
            is_error: false,
            denied: false,
        }),
    )?;
    ensure_eq(
        "non-boolean denied is not denied",
        &decode(
            &json!({ "type": "tool_end", "toolCallId": "c", "isError": false, "denied": "true" }),
        ),
        &Ok(ControllerEvent::ToolEnd {
            tool_call_id: s("c"),
            result: Value::Null,
            is_error: false,
            denied: false,
        }),
    )
}

#[test]
fn malformed_records_skip_while_the_rest_of_the_stream_survives() -> TestResult {
    let body = "data: {\"type\":\"tool_start\",\"toolCallId\":\"a\",\"toolName\":\"view\",\"args\":{}}\n\n\
        data: not json\n\n\
        data: {\"type\":\"tool_end\",\"toolCallId\":\"a\",\"isError\":false}\n\n";
    let mut decoder = SseDecoder::new();
    let payloads = decoder.push(body.as_bytes());
    let events = payloads.iter().map(decode).collect::<Result<Vec<_>, _>>()?;
    ensure_eq(
        "events after a non-JSON frame",
        &events,
        &vec![
            ControllerEvent::ToolStart {
                tool_call_id: s("a"),
                tool_name: s("view"),
                args: json!({}),
            },
            ControllerEvent::ToolEnd {
                tool_call_id: s("a"),
                result: Value::Null,
                is_error: false,
                denied: false,
            },
        ],
    )
}

#[test]
fn only_a_nonempty_nonsuspended_end_finalizes_the_transcript() -> TestResult {
    let mut transcript = RunTranscript::new();
    transcript.apply(&decode(
        &json!({ "type": "error", "error": "provider failed" }),
    )?);
    for event in [
        json!({ "type": "agent_end" }),
        json!({ "type": "agent_end", "reason": "" }),
        json!({ "type": "agent_end", "reason": "suspended" }),
    ] {
        transcript.apply(&decode(&event)?);
        ensure_eq("run remains open", &transcript.terminal, &None)?;
    }
    transcript.apply(&decode(&json!({ "type": "agent_end", "reason": "error" }))?);
    ensure_eq(
        "terminal retains the pending error",
        &transcript.terminal,
        &Some(Terminal {
            reason: s("error"),
            error: Some(s("provider failed")),
        }),
    )
}
