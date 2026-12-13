use serde_json::{Value, json};

use super::error::OmError;
use super::message::{OmMessage, count_message, count_messages};

fn message(id: &str, role: &str, content: Value) -> OmMessage {
    OmMessage {
        id: id.to_owned(),
        role: role.to_owned(),
        message_type: None,
        created_at_ms: None,
        content,
    }
}

fn format2(parts: Value) -> Value {
    json!({ "format": 2, "parts": parts })
}

#[test]
fn text_part_counts_role_and_body_with_message_overhead() -> Result<(), OmError> {
    let m = message(
        "1",
        "user",
        format2(json!([{ "type": "text", "text": "hello there, how are you?" }])),
    );
    assert_eq!(count_message(&m)?, 12);
    Ok(())
}

#[test]
fn tool_result_object_counts_serialized_result() -> Result<(), OmError> {
    let m = message(
        "2",
        "assistant",
        format2(json!([{
            "type": "tool-invocation",
            "toolInvocation": {
                "state": "result",
                "toolCallId": "c",
                "toolName": "lookup",
                "args": { "q": "x" },
                "result": { "rows": [1, 2, 3] }
            }
        }])),
    );
    assert_eq!(count_message(&m)?, 9);
    Ok(())
}

#[test]
fn tool_result_string_counts_raw_string() -> Result<(), OmError> {
    let m = message(
        "3",
        "assistant",
        format2(json!([{
            "type": "tool-invocation",
            "toolInvocation": {
                "state": "result",
                "toolCallId": "c",
                "toolName": "lookup",
                "args": "q=x",
                "result": "done"
            }
        }])),
    );
    assert_eq!(count_message(&m)?, 15);
    Ok(())
}

#[test]
fn encrypted_content_over_threshold_is_redacted() -> Result<(), OmError> {
    let long = "a".repeat(300);
    let m = message(
        "2",
        "assistant",
        format2(json!([{
            "type": "tool-invocation",
            "toolInvocation": {
                "state": "result",
                "toolCallId": "c",
                "toolName": "lookup",
                "args": { "q": "x" },
                "result": { "rows": [1, 2, 3], "encryptedContent": long }
            }
        }])),
    );
    assert_eq!(count_message(&m)?, 26);
    Ok(())
}

#[test]
fn encrypted_content_under_threshold_is_counted() -> Result<(), OmError> {
    let short = "a".repeat(255);
    let m = message(
        "2",
        "assistant",
        format2(json!([{
            "type": "tool-invocation",
            "toolInvocation": {
                "state": "result",
                "toolCallId": "c",
                "toolName": "lookup",
                "args": { "q": "x" },
                "result": { "rows": [1, 2, 3], "encryptedContent": short }
            }
        }])),
    );
    assert_eq!(count_message(&m)?, 60);
    Ok(())
}

#[test]
fn pending_tool_call_without_result_counts_zero() -> Result<(), OmError> {
    let m = message(
        "4",
        "assistant",
        format2(json!([{
            "type": "tool-invocation",
            "toolInvocation": {
                "state": "call",
                "toolCallId": "c",
                "toolName": "lookup",
                "args": { "q": "x" }
            }
        }])),
    );
    assert_eq!(count_message(&m)?, 0);
    Ok(())
}

#[test]
fn output_error_counts_error_text_object() -> Result<(), OmError> {
    let m = message(
        "5",
        "assistant",
        format2(json!([{
            "type": "tool-invocation",
            "toolInvocation": {
                "state": "output-error",
                "toolCallId": "c",
                "toolName": "lookup",
                "args": { "q": 1 },
                "errorText": { "code": 7, "msg": "bad" }
            }
        }])),
    );
    assert_eq!(count_message(&m)?, 19);
    Ok(())
}

#[test]
fn blank_denial_reason_counts_fallback_text() -> Result<(), OmError> {
    let m = message(
        "6",
        "assistant",
        format2(json!([{
            "type": "tool-invocation",
            "toolInvocation": {
                "state": "output-denied",
                "toolCallId": "c",
                "toolName": "rm",
                "args": {},
                "approval": { "reason": "  " }
            }
        }])),
    );
    assert_eq!(count_message(&m)?, 9);
    Ok(())
}

#[test]
fn null_result_with_error_flag_counts_negative_total() -> Result<(), OmError> {
    let m = message(
        "7",
        "assistant",
        format2(json!([{
            "type": "tool-invocation",
            "toolInvocation": {
                "state": "result",
                "toolCallId": "c",
                "toolName": "t",
                "args": { "a": 1.5e21 },
                "result": null,
                "isError": true,
                "errorText": ""
            }
        }])),
    );
    assert_eq!(count_message(&m)?, -3);
    Ok(())
}

#[test]
fn approval_responded_counts_reason_and_args() -> Result<(), OmError> {
    let m = message(
        "13",
        "assistant",
        format2(json!([{
            "type": "tool-invocation",
            "toolInvocation": {
                "state": "approval-responded",
                "toolCallId": "c",
                "toolName": "t",
                "args": { "x": [1, null, "é"] },
                "approval": { "reason": "ok by user" }
            }
        }])),
    );
    assert_eq!(count_message(&m)?, 11);
    Ok(())
}

#[test]
fn step_start_and_reasoning_count_only_text_bearing_parts() -> Result<(), OmError> {
    let m = message(
        "9",
        "assistant",
        format2(json!([
            { "type": "step-start" },
            { "type": "reasoning", "text": "thinking" },
            { "type": "data-om-status", "data": {} },
            { "type": "text", "text": "ok" }
        ])),
    );
    assert_eq!(count_message(&m)?, 7);
    Ok(())
}

#[test]
fn unknown_part_counts_its_serialized_json() -> Result<(), OmError> {
    let m = message(
        "10",
        "user",
        format2(json!([{ "type": "source", "source": { "url": "https://x.test/a" } }])),
    );
    assert_eq!(count_message(&m)?, 23);
    Ok(())
}

#[test]
fn bare_string_content_counts_the_string() -> Result<(), OmError> {
    let m = message("11", "user", json!("plain string body"));
    assert_eq!(count_message(&m)?, 8);
    Ok(())
}

#[test]
fn format1_content_field_is_counted() -> Result<(), OmError> {
    let m = message(
        "12",
        "user",
        json!({ "format": 1, "content": "legacy content field" }),
    );
    assert_eq!(count_message(&m)?, 9);
    Ok(())
}

#[test]
fn conversation_total_adds_overhead_once_and_empty_is_zero() -> Result<(), OmError> {
    let text = message(
        "1",
        "user",
        format2(json!([{ "type": "text", "text": "hello there, how are you?" }])),
    );
    let result = message(
        "2",
        "assistant",
        format2(json!([{
            "type": "tool-invocation",
            "toolInvocation": {
                "state": "result",
                "toolCallId": "c",
                "toolName": "lookup",
                "args": { "q": "x" },
                "result": { "rows": [1, 2, 3], "encryptedContent": "a".repeat(300) }
            }
        }])),
    );
    let plain = message("11", "user", json!("plain string body"));
    assert_eq!(count_messages(&[&text, &result, &plain])?, 70);
    let none: [OmMessage; 0] = [];
    assert_eq!(count_messages(&none)?, 0);
    Ok(())
}

#[test]
fn image_part_is_rejected_rather_than_estimated() {
    let m = message(
        "14",
        "user",
        format2(json!([{ "type": "image", "image": "https://x.test/a.png" }])),
    );
    assert!(matches!(
        count_message(&m),
        Err(OmError::UnsupportedPart(_))
    ));
}
