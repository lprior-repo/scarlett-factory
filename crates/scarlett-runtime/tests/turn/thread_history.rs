use scarlett_runtime::turn::thread_history::chat_history;
use serde_json::{Value, json};

fn user_row(created_at: &str, text: &str) -> Value {
    json!({
        "role": "signal",
        "type": "user",
        "createdAt": created_at,
        "content": {"parts": [{"type": "text", "text": text}]},
    })
}

#[test]
fn refuses_row_without_created_at() {
    let row = json!({
        "role": "signal",
        "type": "user",
        "content": {"parts": [{"type": "text", "text": "hi"}]},
    });
    assert!(chat_history(&[row]).is_err());
}

#[test]
fn refuses_unported_assistant_part() {
    let row = json!({
        "role": "assistant",
        "createdAt": "2026-01-01T00:00:00.001Z",
        "content": {"parts": [{"type": "reasoning", "text": "hmm"}]},
    });
    assert!(chat_history(&[row]).is_err());
}

#[test]
fn refuses_tool_invocation_without_result() {
    let row = json!({
        "role": "assistant",
        "createdAt": "2026-01-01T00:00:00.001Z",
        "content": {"parts": [{
            "type": "tool-invocation",
            "toolInvocation": {
                "state": "call",
                "toolCallId": "c1",
                "toolName": "echo",
                "args": {"text": "x"},
            },
        }]},
    });
    assert!(chat_history(&[row]).is_err());
}

#[test]
fn refuses_unported_row_role() {
    let row = json!({
        "role": "system",
        "createdAt": "2026-01-01T00:00:00.001Z",
        "content": {"parts": [{"type": "text", "text": "x"}]},
    });
    assert!(chat_history(&[row]).is_err());
}

#[test]
fn orders_rows_by_created_at() -> Result<(), Box<dyn std::error::Error>> {
    let rows = [
        user_row("2026-01-01T00:00:00.002Z", "second"),
        json!({
            "role": "user",
            "type": "text",
            "createdAt": "2026-01-01T00:00:00.001Z",
            "content": {"format": 2, "parts": [{"type": "text", "text": "first"}]},
        }),
    ];
    let chat = chat_history(&rows)?;
    assert_eq!(
        chat,
        vec![
            json!({"role": "user", "content": "first"}),
            json!({"role": "user", "content": "second"}),
        ]
    );
    Ok(())
}

fn assistant_row(parts: Value) -> Value {
    json!({
        "role": "assistant",
        "createdAt": "2026-01-01T00:00:00.002Z",
        "content": {"parts": parts},
    })
}

#[test]
fn denied_call_becomes_tool_message_with_reason_and_error_part_is_skipped()
-> Result<(), Box<dyn std::error::Error>> {
    let row = assistant_row(json!([
        {"type": "error", "error": {"message": "boom"}},
        {"type": "tool-invocation", "toolInvocation": {
            "state": "output-denied",
            "toolCallId": "c1",
            "toolName": "echo",
            "args": {"text": "x"},
            "approval": {"reason": "not today"},
        }},
    ]));
    let messages = chat_history(&[row])?;
    assert_eq!(
        messages,
        vec![
            json!({"role": "assistant", "content": null, "tool_calls": [{
                "id": "c1",
                "type": "function",
                "function": {"name": "echo", "arguments": "{\"text\":\"x\"}"},
            }]}),
            json!({"role": "tool", "tool_call_id": "c1", "content": "not today"}),
        ]
    );
    Ok(())
}

#[test]
fn step_start_separates_steps_and_keeps_each_call_with_its_own_step()
-> Result<(), Box<dyn std::error::Error>> {
    let row = assistant_row(json!([
        {"type": "step-start", "model": "m"},
        {"type": "tool-invocation", "toolInvocation": {
            "state": "result",
            "toolCallId": "c1",
            "toolName": "echo",
            "args": {"text": "x"},
            "result": {"echoed": "x"},
        }},
        {"type": "step-start", "model": "m"},
        {"type": "text", "text": "done"},
    ]));
    let messages = chat_history(&[row])?;
    assert_eq!(
        messages,
        vec![
            json!({"role": "assistant", "content": null, "tool_calls": [{
                "id": "c1",
                "type": "function",
                "function": {"name": "echo", "arguments": "{\"text\":\"x\"}"},
            }]}),
            json!({"role": "tool", "tool_call_id": "c1", "content": "{\"echoed\":\"x\"}"}),
            json!({"role": "assistant", "content": "done"}),
        ]
    );
    Ok(())
}

#[test]
fn prompt_window_never_starts_with_an_orphan_tool_result()
-> Result<(), scarlett_runtime::turn::FactoryError> {
    use scarlett_runtime::turn::thread_history::recent_chat;

    let rows = [
        user_row("1", &"old".repeat(1024)),
        json!({"role":"assistant","createdAt":"2","content":{"parts":[{
            "type":"tool-invocation","toolInvocation":{
                "state":"result","toolCallId":"c1","toolName":"echo","args":{},"result":"ok"
            }
        }]}}),
        user_row("3", "new"),
    ];
    assert_eq!(recent_chat(&rows, 4096)?, chat_history(&rows)?);
    assert_eq!(recent_chat(&rows, 512)?, chat_history(&rows[2..])?);
    assert!(recent_chat(&rows, 1)?.is_empty());
    Ok(())
}
