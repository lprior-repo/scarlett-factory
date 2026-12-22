use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq)]
pub enum ToolOutput {
    Json(Value),
    ErrorText(String),
    Denied(String),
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
    fn call_ids(&self) -> impl Iterator<Item = &str> {
        self.parts.iter().filter_map(|part| match part {
            Part::ToolCall { id, .. } | Part::ToolResult { id, .. } => Some(id.as_str()),
            Part::Text(_) => None,
        })
    }

    /// True when `self` re-records the exchange `earlier` already holds: the
    /// same role and the same ordered tool-call IDs, or, for a message with no
    /// IDs at all, identical content.
    fn replays(&self, earlier: &Message) -> bool {
        if self.role != earlier.role {
            return false;
        }
        if self.call_ids().next().is_none() {
            return self == earlier;
        }
        self.call_ids().eq(earlier.call_ids())
    }
}

/// Records `message`, replacing the transcript's final message only when it is
/// a replay of it. Earlier exchanges are never rewritten: tool-call IDs may
/// legitimately recur in later exchanges, and each must keep its position.
pub fn upsert(messages: &mut Vec<Message>, message: Message) {
    match messages.last_mut() {
        Some(last) if message.replays(last) => *last = message,
        _ => messages.push(message),
    }
}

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
            "providerOptions": {"scarlett": {}},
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
        ToolOutput::Denied(reason) => json!({"type": "execution-denied", "reason": reason}),
    }
}
