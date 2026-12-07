//! Refusal paths for reading stored thread rows back as chat history.

use factory_turn::thread_history::chat_history;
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
        user_row("2026-01-01T00:00:00.001Z", "first"),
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
