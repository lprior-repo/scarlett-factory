//! The thread's stored rows, read back as the provider chat messages a turn
//! sends before its new user message. Ports how `@mastra/core` turns stored
//! thread messages into the next model call's history for the row shapes the
//! controller stores: user signals, assistant text, and tool invocations with
//! their results. Any other stored shape is refused rather than guessed.

use serde_json::{Value, json};

use crate::FactoryError;

/// Reads a thread's stored rows. Order is not promised; `chat_history` sorts.
pub trait ThreadHistory {
    fn stored_rows(&self) -> Result<Vec<Value>, FactoryError>;
}

/// Maps stored rows, oldest first by `createdAt`, to chat messages.
pub fn chat_history(rows: &[Value]) -> Result<Vec<Value>, FactoryError> {
    let mut keyed = rows
        .iter()
        .map(|row| Ok((created_at(row)?, row)))
        .collect::<Result<Vec<_>, FactoryError>>()?;
    keyed.sort_by(|a, b| a.0.cmp(b.0));
    let mut chat = Vec::new();
    for (_, row) in keyed {
        chat.extend(row_messages(row)?);
    }
    Ok(chat)
}

fn created_at(row: &Value) -> Result<&str, FactoryError> {
    row["createdAt"]
        .as_str()
        .ok_or_else(|| FactoryError::new("stored row has no createdAt"))
}

fn row_messages(row: &Value) -> Result<Vec<Value>, FactoryError> {
    let parts = &row["content"]["parts"];
    match row["role"].as_str() {
        Some("signal") if row["type"] == "user" => {
            let (text, _) = split_parts(parts, false)?;
            Ok(vec![json!({"role": "user", "content": text})])
        }
        Some("assistant") => assistant_messages(parts),
        other => Err(FactoryError::new(format!(
            "unported stored row role: {other:?}"
        ))),
    }
}

/// One assistant row: its text, then each tool call with a tool message after.
fn assistant_messages(parts: &Value) -> Result<Vec<Value>, FactoryError> {
    let (text, invocations) = split_parts(parts, true)?;
    let mut calls = Vec::new();
    let mut results = Vec::new();
    for invocation in &invocations {
        let id = str_field(invocation, "toolCallId")?;
        let name = str_field(invocation, "toolName")?;
        calls.push(json!({
            "id": id,
            "type": "function",
            "function": {"name": name, "arguments": invocation["args"].to_string()},
        }));
        results.push(json!({
            "role": "tool",
            "tool_call_id": id,
            "content": invocation["result"].to_string(),
        }));
    }
    let content = if text.is_empty() && !calls.is_empty() {
        Value::Null
    } else {
        Value::String(text)
    };
    let mut message = json!({"role": "assistant", "content": content});
    if !calls.is_empty() {
        message["tool_calls"] = Value::Array(calls);
    }
    let mut messages = vec![message];
    messages.extend(results);
    Ok(messages)
}

/// Joins the text parts and collects the finished tool invocations. A tool
/// invocation that is not a finished result is refused, as is any other part
/// type; `step-start` markers carry no content and are skipped. Without
/// `allow_tools`, a tool invocation is refused.
fn split_parts(parts: &Value, allow_tools: bool) -> Result<(String, Vec<Value>), FactoryError> {
    let list = parts
        .as_array()
        .ok_or_else(|| FactoryError::new("stored row has no parts array"))?;
    let mut text = String::new();
    let mut invocations = Vec::new();
    for part in list {
        match part["type"].as_str() {
            Some("text") => text.push_str(str_field(part, "text")?),
            Some("step-start") => {}
            Some("tool-invocation") if allow_tools => {
                let invocation = &part["toolInvocation"];
                if invocation["state"] != "result" {
                    return Err(FactoryError::new(format!(
                        "unported tool state: {}",
                        invocation["state"]
                    )));
                }
                invocations.push(invocation.clone());
            }
            other => {
                return Err(FactoryError::new(format!(
                    "unported stored part: {other:?}"
                )));
            }
        }
    }
    Ok((text, invocations))
}

fn str_field<'a>(value: &'a Value, key: &str) -> Result<&'a str, FactoryError> {
    value[key]
        .as_str()
        .ok_or_else(|| FactoryError::new(format!("stored part has no string {key}")))
}
