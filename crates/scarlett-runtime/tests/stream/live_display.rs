use scarlett_runtime::stream::live_display::{LiveDisplayReducer, default_display_state};
use serde_json::json;

#[test]
fn initial_full_event_emits_idle_display_state() {
    let initial = default_display_state();
    let reducer = LiveDisplayReducer::new(initial.clone(), json!({"totalTokens": 0}));
    let event = reducer.full_event();
    assert_eq!(event["type"], "display_state_changed");
    assert_eq!(event["displayState"]["isRunning"], false);
    assert_eq!(event["displayState"]["currentMessage"], json!(null));
}

#[test]
fn lean_reconnect_before_message_sends_no_message_start() {
    let mut reducer = LiveDisplayReducer::new(default_display_state(), json!({"totalTokens": 0}));
    reducer.apply(&json!({"type": "agent_start"}));
    let reconnect = reducer.lean_reconnect_events();
    for e in &reconnect {
        eprintln!("reconnect event type: {:?}", e["type"]);
    }
    assert!(reconnect.iter().all(|e| e["type"] != "message_start"));
}

#[test]
fn agent_start_sets_running_and_clears_message() {
    let mut reducer = LiveDisplayReducer::new(default_display_state(), json!({"totalTokens": 0}));
    let changed = reducer.apply(&json!({"type": "agent_start"}));
    assert!(changed);
    let event = reducer.full_event();
    assert_eq!(event["displayState"]["isRunning"], true);
    assert_eq!(event["displayState"]["currentMessage"], json!(null));
}

#[test]
fn message_streaming_accumulates_text_deltas() {
    let mut reducer = LiveDisplayReducer::new(default_display_state(), json!({"totalTokens": 0}));
    reducer.apply(&json!({"type": "agent_start"}));
    let msg = json!({
        "id": "msg-1",
        "role": "assistant",
        "content": {"format": 2, "parts": [{"type": "text", "text": ""}]}
    });
    reducer.apply(&json!({"type": "message_start", "message": msg}));
    reducer.apply(&json!({
        "type": "message_update",
        "id": "msg-1",
        "event": {"type": "text-delta", "delta": "Hello "}
    }));
    reducer.apply(&json!({
        "type": "message_update",
        "id": "msg-1",
        "event": {"type": "text-delta", "delta": "world"}
    }));
    let event = reducer.full_event();
    assert_eq!(
        event["displayState"]["currentMessage"]["content"]["parts"][0]["text"],
        "Hello world"
    );
}

#[test]
fn tool_lifecycle_tracks_state_transitions() {
    let mut reducer = LiveDisplayReducer::new(default_display_state(), json!({"totalTokens": 0}));
    reducer.apply(&json!({"type": "agent_start"}));
    reducer.apply(&json!({
        "type": "tool_input_start",
        "toolCallId": "call-1",
        "toolName": "write_file"
    }));
    let event = reducer.full_event();
    assert_eq!(
        event["displayState"]["activeTools"]["call-1"]["status"],
        "streaming_input"
    );
    reducer.apply(&json!({
        "type": "tool_input_delta",
        "toolCallId": "call-1",
        "argsTextDelta": "{\"path\": \"test.txt\"}"
    }));
    reducer.apply(&json!({
        "type": "tool_input_end",
        "toolCallId": "call-1"
    }));
    reducer.apply(&json!({
        "type": "tool_start",
        "toolCallId": "call-1",
        "toolName": "write_file",
        "args": {"path": "test.txt"}
    }));
    let event = reducer.full_event();
    assert_eq!(
        event["displayState"]["activeTools"]["call-1"]["status"],
        "running"
    );
    reducer.apply(&json!({
        "type": "tool_end",
        "toolCallId": "call-1",
        "result": "written",
        "isError": false
    }));
    let event = reducer.full_event();
    assert_eq!(
        event["displayState"]["activeTools"]["call-1"]["status"],
        "completed"
    );
    assert!(event["displayState"]["modifiedFiles"].is_object());
    assert!(event["displayState"]["modifiedFiles"]["test.txt"].is_object());
}

#[test]
fn om_status_updates_progress_state() {
    let mut reducer = LiveDisplayReducer::new(default_display_state(), json!({"totalTokens": 0}));
    let om_event = json!({
        "type": "om_status",
        "windows": {
            "active": {
                "messages": {"tokens": 15000, "threshold": 30000},
                "observations": {"tokens": 0, "threshold": 40000}
            },
            "buffered": {
                "observations": {"status": "idle", "chunks": 0},
                "reflection": {"status": "idle", "inputObservationTokens": 0}
            }
        },
        "generationCount": 0,
        "stepNumber": 0
    });
    reducer.apply(&om_event);
    let event = reducer.full_event();
    assert_eq!(event["displayState"]["omProgress"]["pendingTokens"], 15000);
    assert_eq!(
        event["displayState"]["omProgress"]["thresholdPercent"],
        50.0
    );
    let reconnect = reducer.lean_reconnect_events();
    assert!(reconnect.iter().any(|e| e["type"] == "om_status"));
}

#[test]
fn lean_reconnect_includes_active_message_and_usage() {
    let mut reducer = LiveDisplayReducer::new(default_display_state(), json!({"totalTokens": 500}));
    reducer.apply(&json!({"type": "agent_start"}));
    let msg = json!({
        "id": "msg-2",
        "role": "assistant",
        "content": {"format": 2, "parts": [{"type": "text", "text": ""}]}
    });
    reducer.apply(&json!({"type": "message_start", "message": msg}));
    reducer.apply(&json!({
        "type": "message_update",
        "id": "msg-2",
        "event": {"type": "text-delta", "delta": "partial"}
    }));
    let reconnect = reducer.lean_reconnect_events();
    assert_eq!(reconnect[0]["type"], "message_start");
    assert_eq!(reconnect[0]["message"]["id"], "msg-2");
    assert_eq!(reconnect[1]["type"], "usage_update");
    assert_eq!(reconnect[1]["total"]["totalTokens"], 500);
}

#[test]
fn cold_full_display_has_zero_usage() {
    let initial = default_display_state();
    let reducer = LiveDisplayReducer::new(initial, json!({"totalTokens": 1234}));
    let event = reducer.full_event();
    assert_eq!(event["displayState"]["tokenUsage"]["totalTokens"], 0);
    assert_eq!(*reducer.token_total(), json!({"totalTokens": 1234}));
}

#[test]
fn agent_end_clears_running_and_marks_incomplete_tools_error() {
    let mut reducer = LiveDisplayReducer::new(default_display_state(), json!({"totalTokens": 0}));
    reducer.apply(&json!({"type": "agent_start"}));
    reducer.apply(&json!({
        "type": "tool_start",
        "toolCallId": "call-1",
        "toolName": "read_file",
        "args": {}
    }));
    reducer.apply(&json!({"type": "agent_end", "reason": "complete"}));
    let event = reducer.full_event();
    assert_eq!(event["displayState"]["isRunning"], false);
    assert_eq!(
        event["displayState"]["activeTools"]["call-1"]["status"],
        "error"
    );
}

#[test]
fn live_capture_eight_frame_replay() {
    let mut reducer = LiveDisplayReducer::new(default_display_state(), json!({"totalTokens": 0}));
    let frames = [
        json!({"type": "agent_start"}),
        json!({
            "type": "message_start",
            "message": {
                "id": "user-1",
                "role": "signal",
                "content": {
                    "format": 2,
                    "parts": [{
                        "type": "data-user-message",
                        "data": {
                            "id": "user-1",
                            "type": "user",
                            "contents": "live controller oracle"
                        }
                    }]
                }
            }
        }),
        json!({"type": "message_end", "id": "user-1"}),
        json!({
            "type": "om_status",
            "windows": {
                "active": {
                    "messages": {"tokens": 33, "threshold": 30000},
                    "observations": {"tokens": 0, "threshold": 40000}
                },
                "buffered": {
                    "observations": {"status": "idle"},
                    "reflection": {"status": "idle"}
                }
            },
            "stepNumber": 0,
            "generationCount": 0
        }),
        json!({
            "type": "message_start",
            "message": {
                "id": "asst-1",
                "role": "assistant",
                "content": {
                    "format": 2,
                    "parts": [{"type": "text", "text": ""}]
                }
            }
        }),
        json!({
            "type": "message_update",
            "id": "asst-1",
            "event": {"type": "text-delta", "delta": "oracle:live controller oracle"}
        }),
        json!({"type": "message_end", "id": "asst-1"}),
        json!({"type": "agent_end", "reason": "complete"}),
    ];
    for frame in &frames {
        reducer.apply(frame);
    }
    let event = reducer.full_event();
    assert_eq!(event["displayState"]["isRunning"], false);
    let msg = &event["displayState"]["currentMessage"];
    assert_eq!(msg["id"], "asst-1");
    assert_eq!(
        msg["content"]["parts"][0]["text"],
        "oracle:live controller oracle"
    );
    assert_eq!(event["displayState"]["omProgress"]["pendingTokens"], 33);
}

#[test]
fn thread_changed_resets_thread_scoped_state() {
    let mut reducer = LiveDisplayReducer::new(default_display_state(), json!({"totalTokens": 100}));
    reducer.apply(&json!({"type": "agent_start"}));
    reducer.apply(&json!({
        "type": "tool_start",
        "toolCallId": "call-1",
        "toolName": "read_file",
        "args": {}
    }));
    reducer.apply(&json!({"type": "thread_changed"}));
    let event = reducer.full_event();
    assert_eq!(event["displayState"]["isRunning"], false);
    assert!(event["displayState"]["activeTools"].is_object());
    assert_eq!(
        event["displayState"]["activeTools"]
            .as_object()
            .map(serde_json::Map::len),
        Some(0)
    );
}

#[test]
fn subagent_lifecycle_tracks_status() {
    let mut reducer = LiveDisplayReducer::new(default_display_state(), json!({"totalTokens": 0}));
    reducer.apply(&json!({"type": "agent_start"}));
    reducer.apply(&json!({
        "type": "subagent_start",
        "toolCallId": "sub-1",
        "agentType": "coder",
        "task": "write code",
        "modelId": "claude",
        "forked": false
    }));
    let event = reducer.full_event();
    assert_eq!(
        event["displayState"]["activeSubagents"]["sub-1"]["status"],
        "running"
    );
    reducer.apply(&json!({
        "type": "subagent_text_delta",
        "toolCallId": "sub-1",
        "textDelta": "working..."
    }));
    let event = reducer.full_event();
    assert_eq!(
        event["displayState"]["activeSubagents"]["sub-1"]["textDelta"].as_str(),
        Some("working...")
    );
    reducer.apply(&json!({
        "type": "subagent_end",
        "toolCallId": "sub-1",
        "isError": false,
        "durationMs": 1000,
        "result": "done"
    }));
    let event = reducer.full_event();
    assert_eq!(
        event["displayState"]["activeSubagents"]["sub-1"]["status"],
        "completed"
    );
}
