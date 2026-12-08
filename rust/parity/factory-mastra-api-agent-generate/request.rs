//! Request input parsing: turns, activeTools, and provider request bodies.
use super::STABLE_UUID;
use super::provider::WireEndpoint;
use factory_turn::FactoryError;
use factory_turn::provider::WireRequest;
use factory_turn::rig_boundary::{
    Exchange, Speaker, Turn as RigTurn, anthropic_body, responses_body,
};
use factory_turn::turn_wire::WireKind;
use rig_core::wire::Mode;
use serde_json::{Value, json};
use std::borrow::Cow;

/// The media type an image part is sent as; the request carries none.
const IMAGE_MIME: &str = "image/jpeg";

/// The agent tools an `activeTools` request sends upstream, in the original's
/// Responses shape, or `None` when the request needs the proxied path.
///
/// Mastra keeps the agent's tools whose map key is in `activeTools`, and sends
/// each under that key; an absent list keeps all of them. A kept tool is sent
/// only when its schema is the empty object the native path can build (no
/// properties, no required fields).
pub(super) fn active_tool_definitions(input: &Value, agent: &Value) -> Option<Vec<Value>> {
    let active: Option<Vec<&str>> = match input.get("activeTools") {
        None => None,
        Some(active) => Some(
            active
                .as_array()?
                .iter()
                .map(Value::as_str)
                .collect::<Option<Vec<_>>>()?,
        ),
    };
    let mut definitions = Vec::new();
    let tools = agent.get("tools").and_then(Value::as_object);
    for (key, tool) in tools.into_iter().flat_map(|tools| tools.iter()) {
        if active
            .as_ref()
            .is_some_and(|names| !names.contains(&key.as_str()))
        {
            continue;
        }
        definitions.push(empty_tool_definition(key, tool)?);
    }
    Some(definitions)
}

/// The Responses definition of an agent tool whose input schema has no
/// properties and no required fields, or `None` for any other schema.
fn empty_tool_definition(name: &str, tool: &Value) -> Option<Value> {
    let schema: Value = serde_json::from_str(tool.get("inputSchema")?.as_str()?).ok()?;
    let schema = schema.get("json")?;
    let empty_object = schema.get("type").and_then(Value::as_str) == Some("object")
        && schema
            .get("properties")
            .and_then(Value::as_object)
            .is_some_and(|p| p.is_empty())
        && schema.get("required").is_none();
    if !empty_object {
        return None;
    }
    Some(json!({
        "type": "function",
        "name": name,
        "description": tool.get("description")?.as_str()?,
        "parameters": {
            "$schema": "http://json-schema.org/draft-07/schema#",
            "additionalProperties": false,
            "properties": {},
            "required": [],
            "type": "object",
        },
        "strict": false,
    }))
}

pub(super) fn integer_content_error(message: &Value) -> Option<String> {
    let content = message.get("content")?.as_i64()?;
    Some(format!(
        "Cannot use 'in' operator to search for 'format' in {content}"
    ))
}

/// One content part of a message, in the order the caller sent it.
#[derive(Clone)]
pub(super) enum Part<'a> {
    Text(Cow<'a, str>),
    /// The raw image value; a user turn sends the provider a placeholder for it, other turns send it nothing.
    Image(&'a str),
}

impl Part<'_> {
    pub(super) fn text(&self) -> Option<&str> {
        match self {
            Part::Text(text) => Some(text.as_ref()),
            Part::Image(_) => None,
        }
    }

    /// The text the provider receives for this part; only a user turn's image reaches it, as a placeholder.
    fn upstream(&self, role: &str) -> Option<Cow<'_, str>> {
        match self {
            Part::Text(text) => Some(Cow::Borrowed(text.as_ref())),
            Part::Image(_) if role == "user" => Some(Cow::Owned(format!(
                "[Attachment unavailable: {IMAGE_MIME}]"
            ))),
            Part::Image(_) => None,
        }
    }
}

#[derive(Clone)]
pub(super) struct Turn<'a> {
    pub(super) role: &'a str,
    pub(super) parts: Vec<Part<'a>>,
}

impl<'a> Turn<'a> {
    /// A turn whose only content is one text part.
    pub(super) fn from_text(role: &'a str, text: &'a str) -> Self {
        Turn {
            role,
            parts: vec![Part::Text(Cow::Borrowed(text))],
        }
    }

    /// The message's text: its text parts, one per line.
    pub(super) fn text(&self) -> Cow<'_, str> {
        let texts: Vec<&str> = self.parts.iter().filter_map(Part::text).collect();
        match texts.as_slice() {
            [] => Cow::Borrowed(""),
            [only] => Cow::Borrowed(*only),
            _ => Cow::Owned(texts.join("\n")),
        }
    }
}

pub(super) enum Turns<'a> {
    Native(Vec<Turn<'a>>),
    Invalid,
    Failed(String),
    EmptyMessages,
    Unsupported,
}

pub(super) fn parse_turns(input: &Value) -> Turns<'_> {
    match input.get("messages") {
        Some(Value::String(text)) if text.is_empty() => Turns::EmptyMessages,
        Some(Value::String(text)) => Turns::Native(vec![Turn::from_text("user", text)]),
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
        match parse_content(&message["content"], role) {
            Ok(parts) => turns.push(Turn { role, parts }),
            Err(stop) => return stop,
        }
    }
    Turns::Native(turns)
}

/// A message's content as parts. Non-string, non-array content is invalid input.
fn parse_content<'a>(content: &'a Value, role: &str) -> Result<Vec<Part<'a>>, Turns<'a>> {
    match content {
        Value::String(text) => Ok(vec![Part::Text(Cow::Borrowed(text.as_str()))]),
        Value::Array(parts) => parse_part_array(parts, role),
        _ => Err(Turns::Invalid),
    }
}

const SYSTEM_IMAGE_ERROR: &str = "Invalid system message format. System messages must include 'role' and 'content' properties. The content should be a string.";

/// The data URL an image part is stored and reported under.
fn image_url(image: &str) -> String {
    format!("data:{IMAGE_MIME};base64,{image}")
}

/// User parts stay separate. A system, assistant or tool array keeps its images in place and merges adjacent texts.
fn parse_part_array<'a>(parts: &'a [Value], role: &str) -> Result<Vec<Part<'a>>, Turns<'a>> {
    let mut native = Vec::with_capacity(parts.len());
    for part in parts {
        let Some(kind) = part.get("type") else {
            continue;
        };
        match kind.as_str() {
            Some("text") => match part["text"].as_str() {
                Some(text) => native.push(Part::Text(Cow::Borrowed(text))),
                None => return Err(Turns::Failed("p.text?.trim is not a function".to_owned())),
            },
            Some("image") => match part["image"].as_str() {
                Some(image) => native.push(Part::Image(image)),
                None => return Err(Turns::Unsupported),
            },
            _ => return Err(Turns::Unsupported),
        }
    }
    if role == "user" {
        return Ok(native);
    }
    if role == "system" && native.iter().any(|part| matches!(part, Part::Image(_))) {
        return Err(Turns::Failed(SYSTEM_IMAGE_ERROR.to_owned()));
    }
    let mut merged: Vec<Part<'a>> = Vec::with_capacity(native.len());
    for part in native {
        if let (Some(Part::Text(prev)), Part::Text(text)) = (merged.last_mut(), &part) {
            prev.to_mut().push_str(text);
            continue;
        }
        merged.push(part);
    }
    Ok(merged)
}

/// The system texts the original keeps, in order: an empty text adds nothing and a text equal to an earlier one is dropped.
pub(super) fn system_texts<'a>(texts: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
    let mut kept: Vec<&'a str> = Vec::new();
    for text in texts {
        if !text.is_empty() && !kept.contains(&text) {
            kept.push(text);
        }
    }
    kept
}

/// The provider body for one model call. The instructions lead as system turns, as the original sends them.
pub(super) fn provider_request(
    provider: WireKind,
    model_id: &str,
    instructions: &[&str],
    turns: &[Turn<'_>],
    streaming: bool,
    tools: &[Value],
) -> Result<WireRequest, FactoryError> {
    let upstream: Vec<(Speaker, Vec<Cow<'_, str>>)> = turns
        .iter()
        .filter_map(|turn| {
            let parts: Vec<Cow<'_, str>> = turn
                .parts
                .iter()
                .filter_map(|part| part.upstream(turn.role))
                .collect();
            let only_dropped_images =
                parts.is_empty() && turn.parts.iter().any(|part| matches!(part, Part::Image(_)));
            (!only_dropped_images).then(|| (speaker(turn.role), parts))
        })
        .collect();
    let texts: Vec<Vec<&str>> = upstream
        .iter()
        .map(|(_, parts)| parts.iter().map(Cow::as_ref).collect())
        .collect();
    let mut rig_turns = Vec::with_capacity(instructions.len() + texts.len());
    rig_turns.extend(instructions.iter().map(|text| RigTurn {
        speaker: Speaker::System,
        parts: std::slice::from_ref(text),
    }));
    rig_turns.extend(
        upstream
            .iter()
            .zip(&texts)
            .map(|((who, _), parts)| RigTurn {
                speaker: *who,
                parts: parts.as_slice(),
            }),
    );
    let mode = if streaming {
        Mode::Streaming
    } else {
        Mode::Unary
    };
    let api_key = provider.api_key();
    match provider {
        WireKind::OpenAi => {
            let mut wire = responses_body(
                &api_key,
                &Exchange {
                    model: model_id,
                    max_tokens: None,
                    turns: &rig_turns,
                },
                mode,
            )?;
            if !tools.is_empty() {
                wire.body["tools"] = Value::Array(tools.to_vec());
                wire.body["tool_choice"] = json!("auto");
            }
            Ok(wire)
        }
        WireKind::Anthropic => {
            let max_tokens =
                super::super::factory_mastra_model_dispatch::anthropic_max_output_tokens(model_id)
                    .unwrap_or(super::ANTHROPIC_FALLBACK_MAX_OUTPUT_TOKENS);
            anthropic_body(
                &api_key,
                &Exchange {
                    model: model_id,
                    max_tokens: Some(max_tokens),
                    turns: &rig_turns,
                },
                mode,
            )
        }
    }
}

fn speaker(role: &str) -> Speaker {
    match role {
        "system" => Speaker::System,
        "user" => Speaker::User,
        "assistant" => Speaker::Assistant,
        _ => unreachable!("parse_message_array admits only system, user and assistant"),
    }
}

/// The stored message. A message with no text part has no `content` string;
/// images are kept as file parts plus experimental attachments.
pub(super) fn stored_message(turn: &Turn<'_>, created_at: i64) -> Value {
    let mut attachments = Vec::new();
    let parts: Vec<Value> = turn
        .parts
        .iter()
        .map(|part| match part {
            Part::Text(text) => {
                json!({"type":"text","text":&**text,"createdAt":created_at})
            }
            Part::Image(image) => {
                let url = image_url(image);
                attachments.push(json!({"contentType":IMAGE_MIME,"url":url}));
                json!({"createdAt":created_at,"data":url,"mimeType":IMAGE_MIME,"type":"file"})
            }
        })
        .collect();
    let mut content = json!({"format":2,"parts":parts});
    if turn.parts.iter().any(|part| part.text().is_some()) {
        content["content"] = json!(turn.text());
    }
    if !attachments.is_empty() {
        content["experimental_attachments"] = Value::Array(attachments);
    }
    json!({
        "id":STABLE_UUID,
        "role":turn.role,
        "createdAt":created_at,
        "content":content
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
                .map(|part| match part {
                    Part::Text(text) => {
                        json!({"type":"text","text":&**text,"providerOptions":{"mastra":{"createdAt":created_at}}})
                    }
                    Part::Image(image) => json!({
                        "type":"file",
                        "mediaType":IMAGE_MIME,
                        "data":image_url(image),
                        "providerOptions":{"mastra":{"createdAt":created_at}}
                    }),
                })
                .collect();
            json!({"role":turn.role,"content":content})
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::active_tool_definitions;
    use serde_json::{Value, json};

    fn agent() -> Value {
        json!({"tools": {"notification_inbox": {
            "id": "notification-inbox",
            "description": "Inbox",
            "inputSchema": "{\"json\":{\"type\":\"object\",\"properties\":{}}}",
        }}})
    }

    fn names(definitions: &[Value]) -> Vec<&str> {
        definitions
            .iter()
            .filter_map(|d| d.get("name").and_then(Value::as_str))
            .collect()
    }

    #[test]
    fn active_tools_name_a_tool_by_its_map_key_not_its_id() {
        let input = json!({"activeTools": ["notification_inbox"]});
        let definitions = active_tool_definitions(&input, &agent()).expect("empty schema");
        assert_eq!(names(&definitions), ["notification_inbox"]);
    }

    #[test]
    fn an_active_tool_list_naming_only_the_id_keeps_nothing() {
        let input = json!({"activeTools": ["notification-inbox"]});
        let definitions = active_tool_definitions(&input, &agent()).expect("empty schema");
        assert!(definitions.is_empty());
    }

    #[test]
    fn an_absent_active_tool_list_keeps_every_tool_under_its_key() {
        let definitions = active_tool_definitions(&json!({}), &agent()).expect("empty schema");
        assert_eq!(names(&definitions), ["notification_inbox"]);
    }
}
