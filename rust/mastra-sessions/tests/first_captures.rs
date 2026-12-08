use mastra_sessions::first_captures::{
    CaptureEffect, FirstCaptureAdapter, SessionEvent,
};

fn event_json(event: &SessionEvent) -> String {
    match event {
        SessionEvent::MessageStart { id, role } => {
            format!(
                "{{\"type\":\"message_start\",\"message\":{{\"id\":\"{id}\",\"role\":\"{role}\"}}}}"
            )
        }
        SessionEvent::ToolStart {
            tool_call_id,
            tool_name,
        } => format!(
            "{{\"type\":\"tool_start\",\"toolCallId\":\"{tool_call_id}\",\"toolName\":\"{tool_name}\"}}"
        ),
        SessionEvent::ToolEnd {
            tool_call_id,
            is_error,
            denied,
        } => format!(
            "{{\"type\":\"tool_end\",\"toolCallId\":\"{tool_call_id}\",\"isError\":{is_error},\"denied\":{denied}}}"
        ),
        SessionEvent::ToolSuspended { tool_call_id } => {
            format!("{{\"type\":\"tool_suspended\",\"toolCallId\":\"{tool_call_id}\"}}")
        }
        SessionEvent::ToolSuspensionCancelled { tool_call_id } => {
            format!("{{\"type\":\"tool_suspension_cancelled\",\"toolCallId\":\"{tool_call_id}\"}}")
        }
        SessionEvent::AgentEnd => {
            "{\"type\":\"agent_end\"}".to_owned()
        }
        SessionEvent::Other => {
            "{\"type\":\"other\"}".to_owned()
        }
    }
}

#[test]
fn first_message_from_user_after_signal() {
    let mut adapter = FirstCaptureAdapter::new();

    // Signal messages should not trigger capture
    let signal = SessionEvent::MessageStart {
        id: "sig-1".to_owned(),
        role: "signal".to_owned(),
    };
    assert_eq!(
        event_json(&signal),
        r#"{"type":"message_start","message":{"id":"sig-1","role":"signal"}}"#
    );
    assert!(adapter.process(&signal).is_none());

    // First user message triggers capture
    let user_msg = SessionEvent::MessageStart {
        id: "msg-1".to_owned(),
        role: "user".to_owned(),
    };
    assert_eq!(
        event_json(&user_msg),
        r#"{"type":"message_start","message":{"id":"msg-1","role":"user"}}"#
    );
    let effect = adapter.process(&user_msg);
    assert_eq!(effect, Some(CaptureEffect::FirstMessage));
    assert!(adapter.has_first_message());

    // Duplicate/replay should not re-trigger
    let replay = SessionEvent::MessageStart {
        id: "msg-1".to_owned(),
        role: "user".to_owned(),
    };
    assert!(adapter.process(&replay).is_none());
}

#[test]
fn first_message_from_assistant() {
    let mut adapter = FirstCaptureAdapter::new();

    // Assistant message also triggers capture
    let assistant_msg = SessionEvent::MessageStart {
        id: "msg-1".to_owned(),
        role: "assistant".to_owned(),
    };
    let effect = adapter.process(&assistant_msg);
    assert_eq!(effect, Some(CaptureEffect::FirstMessage));
    assert!(adapter.has_first_message());
}

#[test]
fn first_meaningful_exec() {
    let mut adapter = FirstCaptureAdapter::new();

    // Non-meaningful tool should not trigger
    let tool_start = SessionEvent::ToolStart {
        tool_call_id: "tc-1".to_owned(),
        tool_name: "memory_recall".to_owned(),
    };
    adapter.process(&tool_start);
    let tool_end = SessionEvent::ToolEnd {
        tool_call_id: "tc-1".to_owned(),
        is_error: false,
        denied: false,
    };
    assert!(adapter.process(&tool_end).is_none());
    assert!(!adapter.has_first_exec());

    // Meaningful tool triggers capture
    let meaningful_start = SessionEvent::ToolStart {
        tool_call_id: "tc-2".to_owned(),
        tool_name: "write_file".to_owned(),
    };
    adapter.process(&meaningful_start);
    let meaningful_end = SessionEvent::ToolEnd {
        tool_call_id: "tc-2".to_owned(),
        is_error: false,
        denied: false,
    };
    let effect = adapter.process(&meaningful_end);
    assert_eq!(effect, Some(CaptureEffect::FirstMeaningfulExec));
    assert!(adapter.has_first_exec());
}

#[test]
fn error_tool_does_not_trigger() {
    let mut adapter = FirstCaptureAdapter::new();

    let tool_start = SessionEvent::ToolStart {
        tool_call_id: "tc-1".to_owned(),
        tool_name: "write_file".to_owned(),
    };
    adapter.process(&tool_start);
    let tool_end = SessionEvent::ToolEnd {
        tool_call_id: "tc-1".to_owned(),
        is_error: true,
        denied: false,
    };
    assert!(adapter.process(&tool_end).is_none());
    assert!(!adapter.has_first_exec());
}

#[test]
fn denied_tool_does_not_trigger() {
    let mut adapter = FirstCaptureAdapter::new();

    let tool_start = SessionEvent::ToolStart {
        tool_call_id: "tc-1".to_owned(),
        tool_name: "write_file".to_owned(),
    };
    adapter.process(&tool_start);
    let tool_end = SessionEvent::ToolEnd {
        tool_call_id: "tc-1".to_owned(),
        is_error: false,
        denied: true,
    };
    assert!(adapter.process(&tool_end).is_none());
    assert!(!adapter.has_first_exec());
}

#[test]
fn suspended_then_cancelled_tool_does_not_trigger() {
    let mut adapter = FirstCaptureAdapter::new();

    let tool_start = SessionEvent::ToolStart {
        tool_call_id: "tc-1".to_owned(),
        tool_name: "write_file".to_owned(),
    };
    adapter.process(&tool_start);
    let suspended = SessionEvent::ToolSuspended {
        tool_call_id: "tc-1".to_owned(),
    };
    adapter.process(&suspended);
    let cancelled = SessionEvent::ToolSuspensionCancelled {
        tool_call_id: "tc-1".to_owned(),
    };
    adapter.process(&cancelled);
    // Tool is now out of tracking
    let tool_end = SessionEvent::ToolEnd {
        tool_call_id: "tc-1".to_owned(),
        is_error: false,
        denied: false,
    };
    assert!(adapter.process(&tool_end).is_none());
    assert!(!adapter.has_first_exec());
}

#[test]
fn agent_end_clears_pending_tools() {
    let mut adapter = FirstCaptureAdapter::new();

    let tool_start = SessionEvent::ToolStart {
        tool_call_id: "tc-1".to_owned(),
        tool_name: "write_file".to_owned(),
    };
    adapter.process(&tool_start);
    let agent_end = SessionEvent::AgentEnd;
    adapter.process(&agent_end);
    // Tool tracking cleared
    let tool_end = SessionEvent::ToolEnd {
        tool_call_id: "tc-1".to_owned(),
        is_error: false,
        denied: false,
    };
    assert!(adapter.process(&tool_end).is_none());
    assert!(!adapter.has_first_exec());
}

#[test]
fn workspace_tool_triggers() {
    let mut adapter = FirstCaptureAdapter::new();

    let tool_start = SessionEvent::ToolStart {
        tool_call_id: "tc-1".to_owned(),
        tool_name: "mastra_workspace_write_file".to_owned(),
    };
    adapter.process(&tool_start);
    let tool_end = SessionEvent::ToolEnd {
        tool_call_id: "tc-1".to_owned(),
        is_error: false,
        denied: false,
    };
    let effect = adapter.process(&tool_end);
    assert_eq!(effect, Some(CaptureEffect::FirstMeaningfulExec));
}

#[test]
fn both_captures_in_order() {
    let mut adapter = FirstCaptureAdapter::new();

    // First message
    let user_msg = SessionEvent::MessageStart {
        id: "msg-1".to_owned(),
        role: "user".to_owned(),
    };
    let effect = adapter.process(&user_msg);
    assert_eq!(effect, Some(CaptureEffect::FirstMessage));

    // First exec
    let tool_start = SessionEvent::ToolStart {
        tool_call_id: "tc-1".to_owned(),
        tool_name: "execute_command".to_owned(),
    };
    adapter.process(&tool_start);
    let tool_end = SessionEvent::ToolEnd {
        tool_call_id: "tc-1".to_owned(),
        is_error: false,
        denied: false,
    };
    let effect = adapter.process(&tool_end);
    assert_eq!(effect, Some(CaptureEffect::FirstMeaningfulExec));

    assert!(adapter.has_first_message());
    assert!(adapter.has_first_exec());
}

#[test]
fn exec_before_message() {
    let mut adapter = FirstCaptureAdapter::new();

    // Exec first
    let tool_start = SessionEvent::ToolStart {
        tool_call_id: "tc-1".to_owned(),
        tool_name: "view".to_owned(),
    };
    adapter.process(&tool_start);
    let tool_end = SessionEvent::ToolEnd {
        tool_call_id: "tc-1".to_owned(),
        is_error: false,
        denied: false,
    };
    let effect = adapter.process(&tool_end);
    assert_eq!(effect, Some(CaptureEffect::FirstMeaningfulExec));

    // Message after
    let assistant_msg = SessionEvent::MessageStart {
        id: "msg-1".to_owned(),
        role: "assistant".to_owned(),
    };
    let effect = adapter.process(&assistant_msg);
    assert_eq!(effect, Some(CaptureEffect::FirstMessage));
}

#[test]
fn all_meaningful_tool_names() {
    let tool_names = [
        "view",
        "write_file",
        "string_replace_lsp",
        "find_files",
        "delete_file",
        "file_stat",
        "mkdir",
        "search_content",
        "ast_smart_edit",
        "lsp_inspect",
        "execute_command",
        "get_process_output",
        "kill_process",
    ];

    for name in tool_names {
        let mut adapter = FirstCaptureAdapter::new();
        let tool_start = SessionEvent::ToolStart {
            tool_call_id: "tc-1".to_owned(),
            tool_name: name.to_owned(),
        };
        adapter.process(&tool_start);
        let tool_end = SessionEvent::ToolEnd {
            tool_call_id: "tc-1".to_owned(),
            is_error: false,
            denied: false,
        };
        let effect = adapter.process(&tool_end);
        assert_eq!(
            effect,
            Some(CaptureEffect::FirstMeaningfulExec),
            "tool {name} should be meaningful"
        );
    }
}