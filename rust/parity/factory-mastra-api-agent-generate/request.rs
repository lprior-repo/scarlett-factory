//! Request input parsing: turns, activeTools, and provider message shapes.
use super::STABLE_UUID;
use serde_json::{Value, json};
use std::borrow::Cow;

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
    /// Text parts in order. A string content is one part; a user array keeps one per text part.
    pub(super) parts: Vec<&'a str>,
}

impl<'a> Turn<'a> {
    /// The turn's text: its single part, or the parts joined by newlines.
    pub(super) fn text(&self) -> Cow<'a, str> {
        match self.parts.as_slice() {
            [only] => Cow::Borrowed(only),
            parts => Cow::Owned(parts.join("\n")),
        }
    }
}

pub(super) enum Turns<'a> {
    Native(Vec<Turn<'a>>),
    Invalid,
    MissingMessages,
    Failed(String),
    Proxy,
}

pub(super) fn parse_turns(input: &Value) -> Turns<'_> {
    match input.get("messages") {
        Some(Value::String(text)) if text.is_empty() => Turns::MissingMessages,
        Some(Value::String(text)) => Turns::Native(vec![Turn {
            role: "user",
            parts: vec![text],
        }]),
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
        let parts = match &message["content"] {
            Value::String(text) => vec![text.as_str()],
            Value::Array(items) => match content_text_parts(items, role) {
                Ok(parts) => parts,
                Err(turns) => return turns,
            },
            _ => return Turns::Invalid,
        };
        turns.push(Turn { role, parts });
    }
    Turns::Native(turns)
}

/// Text parts of an array content. Parts without a `type` are dropped; other
/// non-text parts keep the proxied path. Only user turns may carry several parts.
fn content_text_parts<'a>(items: &'a [Value], role: &str) -> Result<Vec<&'a str>, Turns<'a>> {
    let mut parts = Vec::with_capacity(items.len());
    for item in items {
        let Some(item) = item.as_object() else {
            return Err(Turns::Proxy);
        };
        match item.get("type") {
            None if role == "user" => {}
            Some(kind) if kind == "text" => match item.get("text") {
                Some(Value::String(text)) => parts.push(text.as_str()),
                _ if role == "user" => {
                    return Err(Turns::Failed("p.text?.trim is not a function".to_owned()));
                }
                _ => return Err(Turns::Proxy),
            },
            Some(_) => return Err(Turns::Proxy),
            None => return Err(Turns::Proxy),
        }
    }
    if role != "user" && parts.len() != 1 {
        return Err(Turns::Proxy);
    }
    Ok(parts)
}

/// The OpenAI Responses input item for a turn; a user turn with no text parts is
/// dropped upstream, so it has no item.
pub(super) fn provider_message(turn: &Turn<'_>) -> Option<Value> {
    if turn.role == "user" {
        if turn.parts.is_empty() {
            return None;
        }
        let parts: Vec<Value> = turn
            .parts
            .iter()
            .map(|text| json!({"type":"input_text","text":text}))
            .collect();
        Some(json!({"role":"user","content":parts}))
    } else {
        Some(json!({"role":turn.role,"content":turn.text()}))
    }
}

pub(super) fn stored_message(role: &str, parts: &[&str], created_at: i64) -> Value {
    if parts.is_empty() {
        return json!({
            "id":STABLE_UUID,
            "role":role,
            "createdAt":created_at,
            "content":{"format":2,"parts":[]}
        });
    }
    let stored_parts: Vec<Value> = parts
        .iter()
        .map(|text| json!({"type":"text","text":text,"createdAt":created_at}))
        .collect();
    json!({
        "id":STABLE_UUID,
        "role":role,
        "createdAt":created_at,
        "content":{"format":2,"parts":stored_parts,"content":parts.join("\n")}
    })
}

pub(super) fn turn_messages(turns: &[Turn<'_>], created_at: i64) -> Vec<Value> {
    turns
        .iter()
        .filter(|turn| turn.role != "system")
        .map(|turn| {
            let content: Vec<Value> = turn
                .parts
                .iter()
                .map(|text| json!({"type":"text","text":text,"providerOptions":{"mastra":{"createdAt":created_at}}}))
                .collect();
            json!({"role":turn.role,"content":content})
        })
        .collect()
}
