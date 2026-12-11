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
    fn key(&self) -> Option<&str> {
        self.parts.iter().find_map(|part| match part {
            Part::ToolCall { id, .. } | Part::ToolResult { id, .. } => Some(id.as_str()),
            Part::Text(_) => None,
        })
    }
}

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
        ToolOutput::Denied(reason) => json!({"type": "execution-denied", "reason": reason}),
    }
}
