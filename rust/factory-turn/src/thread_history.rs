//! The thread's stored rows, read back as the provider chat messages a turn
//! sends before its new user message. Ports how `@mastra/core` turns stored
//! thread messages into the next model call's history for the row shapes the
//! controller stores: user signals, assistant text, tool invocations with
//! their results or denials, step boundaries, and provider error parts (which
//! the original does not send). Any other stored shape is refused rather than
//! guessed.

use serde_json::{Value, json};

use crate::FactoryError;

/// Reads a thread's stored rows. Order is not promised; `chat_history` sorts.
pub trait ThreadHistory {
    fn stored_rows(&self) -> Result<Vec<Value>, FactoryError>;
}

/// The tool message content the original sends for a call the user declined
/// without a stored reason.
const DEFAULT_DENIAL: &str = "Tool call was not approved by the user";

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
            Ok(vec![json!({"role": "user", "content": user_text(parts)?})])
        }
        Some("assistant") => assistant_messages(parts),
        other => Err(FactoryError::new(format!(
            "unported stored row role: {other:?}"
        ))),
    }
}

/// One step of an assistant row: its text, its calls, and their tool messages.
#[derive(Default)]
struct Step {
    text: String,
    calls: Vec<Value>,
    results: Vec<Value>,
}

impl Step {
    /// Adds a finished call (`result`) or a declined one (`output-denied`).
    fn push_call(&mut self, invocation: &Value) -> Result<(), FactoryError> {
        let id = str_field(invocation, "toolCallId")?;
        let name = str_field(invocation, "toolName")?;
        let content = match invocation["state"].as_str() {
            Some("result") => invocation["result"].to_string(),
            Some("output-denied") => invocation["approval"]["reason"]
                .as_str()
                .unwrap_or(DEFAULT_DENIAL)
                .to_owned(),
            other => {
                return Err(FactoryError::new(format!("unported tool state: {other:?}")));
            }
        };
        self.calls.push(json!({
            "id": id,
            "type": "function",
            "function": {"name": name, "arguments": invocation["args"].to_string()},
        }));
        self.results.push(json!({
            "role": "tool",
            "tool_call_id": id,
            "content": content,
        }));
        Ok(())
    }

    /// Emits the step as an assistant message, then its tool messages. A step
    /// with neither text nor calls emits nothing.
    fn flush(&mut self, messages: &mut Vec<Value>) {
        if self.text.is_empty() && self.calls.is_empty() {
            return;
        }
        let content = if self.text.is_empty() && !self.calls.is_empty() {
            Value::Null
        } else {
            Value::String(std::mem::take(&mut self.text))
        };
        let mut message = json!({"role": "assistant", "content": content});
        if !self.calls.is_empty() {
            message["tool_calls"] = Value::Array(std::mem::take(&mut self.calls));
        }
        messages.push(message);
        messages.append(&mut self.results);
    }
}

/// An assistant row as one assistant message per step. A `step-start` marker
/// ends a step, so a step's calls share one message and each later step is
/// its own message.
fn assistant_messages(parts: &Value) -> Result<Vec<Value>, FactoryError> {
    let mut messages = Vec::new();
    let mut step = Step::default();
    for part in part_list(parts)? {
        match part["type"].as_str() {
            Some("text") => step.text.push_str(str_field(part, "text")?),
            Some("step-start") => step.flush(&mut messages),
            Some("tool-invocation") => step.push_call(&part["toolInvocation"])?,
            // A provider error is stored on the thread but never sent back.
            Some("error") => {}
            other => {
                return Err(FactoryError::new(format!(
                    "unported stored part: {other:?}"
                )));
            }
        }
    }
    step.flush(&mut messages);
    Ok(messages)
}

/// A user signal's text. `step-start` markers carry no content and are skipped;
/// any other part type is refused.
fn user_text(parts: &Value) -> Result<String, FactoryError> {
    let mut text = String::new();
    for part in part_list(parts)? {
        match part["type"].as_str() {
            Some("text") => text.push_str(str_field(part, "text")?),
            Some("step-start") => {}
            other => {
                return Err(FactoryError::new(format!(
                    "unported stored part: {other:?}"
                )));
            }
        }
    }
    Ok(text)
}

fn part_list(parts: &Value) -> Result<&[Value], FactoryError> {
    parts
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| FactoryError::new("stored row has no parts array"))
}

fn str_field<'a>(value: &'a Value, key: &str) -> Result<&'a str, FactoryError> {
    value[key]
        .as_str()
        .ok_or_else(|| FactoryError::new(format!("stored part has no string {key}")))
}
