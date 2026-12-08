//! The turn's assistant and tool messages. One list feeds both the next
//! provider request (wire form) and the outcome (Mastra response form).

use serde_json::{Value, json};

/// What a tool produced: its JSON value, or the error text the model sees.
#[derive(Clone, Debug, PartialEq)]
pub enum ToolOutput {
    Json(Value),
    ErrorText(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    Text(String),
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
            Part::Text(_) => None,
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

/// The message in provider wire form. Tool results go out as a `user` turn.
pub fn to_wire(message: &Message) -> Value {
    let role = match message.role {
        Role::Assistant => "assistant",
        Role::Tool => "user",
    };
    let content: Vec<Value> = message.parts.iter().map(wire_part).collect();
    json!({"role": role, "content": content})
}

fn wire_part(part: &Part) -> Value {
    match part {
        Part::Text(text) => json!({"type": "text", "text": text}),
        Part::ToolCall { id, name, input } => {
            json!({"type": "tool_use", "id": id, "name": name, "input": input})
        }
        Part::ToolResult { id, output, .. } => match output {
            ToolOutput::Json(value) => {
                json!({"type": "tool_result", "tool_use_id": id, "content": value.to_string()})
            }
            ToolOutput::ErrorText(text) => json!({
                "type": "tool_result",
                "tool_use_id": id,
                "content": text,
                "is_error": true,
            }),
        },
    }
}

/// The message in the outcome's response form.
pub fn to_outcome(message: &Message) -> Value {
    let role = match message.role {
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    };
    let content: Vec<Value> = message.parts.iter().map(outcome_part).collect();
    json!({"role": role, "content": content})
}

fn outcome_part(part: &Part) -> Value {
    match part {
        Part::Text(text) => json!({
            "type": "text",
            "text": text,
            "providerOptions": {"mastra": {}},
        }),
        Part::ToolCall { id, name, input } => json!({
            "type": "tool-call",
            "toolCallId": id,
            "toolName": name,
            "input": input,
        }),
        Part::ToolResult {
            id,
            name,
            input,
            output,
        } => json!({
            "type": "tool-result",
            "toolCallId": id,
            "toolName": name,
            "output": outcome_output(output),
            "input": input,
        }),
    }
}

fn outcome_output(output: &ToolOutput) -> Value {
    match output {
        ToolOutput::Json(value) => json!({"type": "json", "value": value}),
        ToolOutput::ErrorText(text) => json!({"type": "error-text", "value": text}),
    }
}
