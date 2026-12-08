//! The turn's assistant and tool messages. One list feeds both the next
//! provider request (wire form) and the outcome (Mastra response form).

use serde_json::{Value, json};

use crate::state_signal::StateSignal;

/// What a tool produced: its JSON value, or the error text the model sees.
#[derive(Clone, Debug, PartialEq)]
pub enum ToolOutput {
    Json(Value),
    ErrorText(String),
    /// The call was refused before it ran; the reason is what the model sees.
    Denied(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    Text(String),
    /// A state signal the turn published before a model call. `record` is what
    /// the signal's processor reads back from the transcript on later steps.
    Signal {
        state_id: String,
        signal: StateSignal,
        record: Value,
    },
    ToolCall {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        id: String,
        name: String,
        input: Value,
        output: ToolOutput,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
    Tool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub role: Role,
    pub parts: Vec<Part>,
}

impl Message {
    /// The tool-call id that identifies this message: its first call or result.
    fn key(&self) -> Option<&str> {
        self.parts.iter().find_map(|part| match part {
            Part::ToolCall { id, .. } | Part::ToolResult { id, .. } => Some(id.as_str()),
            Part::Text(_) | Part::Signal { .. } => None,
        })
    }
}

/// Appends a message, or replaces the message of the same role already holding
/// the same tool-call id. The original's message list does this: a stub that
/// reuses one tool-call id on every step leaves one assistant/tool pair, not
/// one pair per step (see `MAP.md`, step-limit replay).
pub fn upsert(messages: &mut Vec<Message>, message: Message) {
    let existing = message.key().and_then(|key| {
        messages
            .iter()
            .position(|m| m.role == message.role && m.key() == Some(key))
    });
    match existing {
        Some(index) => messages[index] = message,
        None => messages.push(message),
    }
}

/// The message in the outcome's response form. Signal messages are the turn's
/// own state notices, not model output, so they are not reported.
pub fn to_outcome(message: &Message) -> Option<Value> {
    let role = match message.role {
        Role::Assistant => "assistant",
        Role::Tool => "tool",
        Role::User => return None,
    };
    let content: Vec<Value> = message.parts.iter().filter_map(outcome_part).collect();
    Some(json!({"role": role, "content": content}))
}

fn outcome_part(part: &Part) -> Option<Value> {
    match part {
        Part::Text(text) => Some(json!({
            "type": "text",
            "text": text,
            "providerOptions": {"mastra": {}},
        })),
        Part::Signal { .. } => None,
        Part::ToolCall { id, name, input } => Some(json!({
            "type": "tool-call",
            "toolCallId": id,
            "toolName": name,
            "input": input,
        })),
        Part::ToolResult {
            id,
            name,
            input,
            output,
        } => Some(json!({
            "type": "tool-result",
            "toolCallId": id,
            "toolName": name,
            "output": outcome_output(output),
            "input": input,
        })),
    }
}

fn outcome_output(output: &ToolOutput) -> Value {
    match output {
        ToolOutput::Json(value) => json!({"type": "json", "value": value}),
        ToolOutput::ErrorText(text) => json!({"type": "error-text", "value": text}),
        ToolOutput::Denied(reason) => json!({"type": "execution-denied", "reason": reason}),
    }
}
