//! Request input parsing: turns, activeTools, and provider message shapes.
use super::STABLE_UUID;
use serde_json::{Value, json};

/// Mastra filters the agent's tools by `activeTools`; a request with no
/// overlapping names sends no tools upstream and runs the tool-less path.
/// An absent `activeTools` or one naming a non-string keeps the proxied path; a non-array value is rejected before this check.
pub(super) fn active_tools_are_inert(input: &Value, agent: &Value) -> bool {
    let Some(active) = input.get("activeTools").and_then(Value::as_array) else {
        return false;
    };
    let agent_tools = agent.get("tools").and_then(Value::as_object);
    active.iter().all(|name| {
        name.as_str()
            .is_some_and(|name| !agent_tools.is_some_and(|tools| tools.contains_key(name)))
    })
}

pub(super) fn integer_content_error(message: &Value) -> Option<String> {
    let content = message.get("content")?.as_i64()?;
    Some(format!(
        "Cannot use 'in' operator to search for 'format' in {content}"
    ))
}

pub(super) struct Turn<'a> {
    pub(super) role: &'a str,
    pub(super) text: &'a str,
}

pub(super) enum Turns<'a> {
    Native(Vec<Turn<'a>>),
    Invalid,
    Failed(String),
    Proxy,
}

pub(super) fn parse_turns(input: &Value) -> Turns<'_> {
    match input.get("messages") {
        Some(Value::String(text)) if text.is_empty() => Turns::Proxy,
        Some(Value::String(text)) => Turns::Native(vec![Turn { role: "user", text }]),
        Some(Value::Array(messages)) => parse_message_array(messages),
        _ => Turns::Invalid,
    }
}

pub(super) fn parse_message_array(messages: &[Value]) -> Turns<'_> {
    if messages
        .iter()
        .any(|message| message.get("role").and_then(Value::as_str).is_none())
    {
        return Turns::Invalid;
    }
    if let Some(message) = messages.iter().find_map(integer_content_error) {
        return Turns::Failed(message);
    }
    let mut turns = Vec::with_capacity(messages.len());
    for message in messages {
        let raw_role = message["role"].as_str().unwrap_or_default();
        let role = match raw_role {
            "system" | "user" | "assistant" => raw_role,
            "tool" => "assistant",
            _ => return Turns::Failed(format!("Unsupported role: {raw_role}")),
        };
        let text = match &message["content"] {
            Value::String(text) => text.as_str(),
            Value::Array(_) if raw_role == "tool" => return Turns::Proxy,
            Value::Array(parts) if role != "system" => match parts.as_slice() {
                [part] if part["type"] == "text" => match part["text"].as_str() {
                    Some(text) => text,
                    None => return Turns::Proxy,
                },
                _ => return Turns::Proxy,
            },
            Value::Array(_) => return Turns::Proxy,
            _ => return Turns::Invalid,
        };
        turns.push(Turn { role, text });
    }
    Turns::Native(turns)
}

pub(super) fn provider_message(turn: &Turn<'_>) -> Value {
    if turn.role == "user" {
        json!({"role":"user","content":[{"type":"input_text","text":turn.text}]})
    } else {
        json!({"role":turn.role,"content":turn.text})
    }
}

pub(super) fn stored_message(role: &str, text: &str, created_at: i64) -> Value {
    json!({
        "id":STABLE_UUID,
        "role":role,
        "createdAt":created_at,
        "content":{"format":2,"parts":[{"type":"text","text":text,"createdAt":created_at}],"content":text}
    })
}

pub(super) fn turn_messages(turns: &[Turn<'_>], created_at: i64) -> Vec<Value> {
    turns
        .iter()
        .filter(|turn| turn.role != "system")
        .map(|turn| {
            json!({"role":turn.role,"content":[{"type":"text","text":turn.text,"providerOptions":{"mastra":{"createdAt":created_at}}}]})
        })
        .collect()
}
