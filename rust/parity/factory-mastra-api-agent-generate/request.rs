use super::provider::WireEndpoint;
use super::{AgentProvider, STABLE_UUID};
use factory_turn::FactoryError;
use factory_turn::provider::WireRequest;
use factory_turn::rig_boundary::{
    Exchange, Speaker, Turn as RigTurn, anthropic_body, chat_body, responses_body,
};
use factory_turn::turn_wire::WireKind;
use mastra_contracts::provider_registry::js::{js_string, truthy};
use rig_core::wire::Mode;
use serde_json::{Value, json};
use std::borrow::Cow;

const IMAGE_MIME: &str = "image/jpeg";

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
    for tool in tools.into_iter().flat_map(|tools| tools.values()) {
        let id = tool.get("id")?.as_str()?;
        if active.as_ref().is_some_and(|names| !names.contains(&id)) {
            continue;
        }
        let mut schema: Value = serde_json::from_str(tool.get("inputSchema")?.as_str()?).ok()?;
        let mut parameters = schema.get_mut("json")?.take();
        if super::task_wire::task_name(id).is_none()
            && !(parameters["type"] == "object"
                && parameters["properties"]
                    .as_object()
                    .is_some_and(|p| p.is_empty())
                && parameters.get("required").is_none())
        {
            return None;
        }
        parameters["$schema"] = json!("http://json-schema.org/draft-07/schema#");
        if parameters.get("required").is_none() {
            parameters["required"] = json!([]);
        }
        definitions.push(json!({
            "type":"function", "name":id, "description":tool.get("description")?.as_str()?,
            "parameters":parameters,"strict":false
        }));
    }
    Some(definitions)
}

pub(super) fn integer_content_error(message: &Value) -> Option<String> {
    let content = message.get("content")?.as_i64()?;
    Some(format!(
        "Cannot use 'in' operator to search for 'format' in {content}"
    ))
}

#[derive(Clone)]
pub(super) enum Part<'a> {
    Text(Cow<'a, str>),
    Image(&'a str),
}

impl Part<'_> {
    pub(super) fn text(&self) -> Option<&str> {
        match self {
            Part::Text(text) => Some(text.as_ref()),
            Part::Image(_) => None,
        }
    }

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
    pub(super) fn from_text(role: &'a str, text: &'a str) -> Self {
        Turn {
            role,
            parts: vec![Part::Text(Cow::Borrowed(text))],
        }
    }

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

fn parse_content<'a>(content: &'a Value, role: &str) -> Result<Vec<Part<'a>>, Turns<'a>> {
    match content {
        Value::String(text) => Ok(vec![Part::Text(Cow::Borrowed(text.as_str()))]),
        Value::Array(parts) => parse_part_array(parts, role),
        _ => Err(Turns::Invalid),
    }
}

const INVALID_SYSTEM_MESSAGE: &str = "Invalid system message format. System messages must include 'role' and 'content' properties. The content should be a string.";

fn image_url(image: &str) -> String {
    format!("data:{IMAGE_MIME};base64,{image}")
}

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
        return Err(Turns::Failed(INVALID_SYSTEM_MESSAGE.to_owned()));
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

pub(super) struct Instruction<'a> {
    pub(super) text: Cow<'a, str>,
    options: &'a Value,
}

pub(super) fn apply_cache(
    provider: WireKind,
    system: &[Instruction<'_>],
    body: &mut Value,
) -> Vec<Value> {
    let mut warnings = Vec::new();
    let mut count = 0;
    let blocks = match provider {
        WireKind::OpenAi => body.get_mut("input"),
        WireKind::Anthropic => body.get_mut("system"),
    };
    let Some(blocks) = blocks.and_then(Value::as_array_mut) else {
        return warnings;
    };
    for (block, instruction) in blocks.iter_mut().zip(system) {
        let options = instruction.options;
        match provider {
            WireKind::OpenAi => {
                if let Some(content) = block.get_mut("content") {
                    factory_turn::responses_continuation::set_system_breakpoint(content, options);
                }
            }
            WireKind::Anthropic => {
                let provider = &options["anthropic"];
                let cache = provider
                    .get("cacheControl")
                    .filter(|v| !v.is_null())
                    .or_else(|| provider.get("cache_control"));
                let Some(cache) = cache.filter(|v| truthy(Some(v))) else {
                    continue;
                };
                count += 1;
                if count <= 4 {
                    block["cache_control"] = cache.clone();
                } else {
                    warnings.push(json!({"type":"unsupported","feature":"cacheControl breakpoint limit",
                        "details":format!("Maximum 4 cache breakpoints exceeded (found {count}). This breakpoint will be ignored.")}));
                }
            }
        }
    }
    warnings
}

pub(super) fn instructions<'a>(
    input: &'a Value,
    agent: &'a Value,
) -> Result<Vec<Instruction<'a>>, String> {
    let source = input
        .get("instructions")
        .filter(|v| truthy(Some(v)))
        .unwrap_or(&agent["instructions"]);
    let mut kept: Vec<Instruction<'a>> = Vec::new();
    for item in messages(source).iter().flat_map(messages) {
        let text = match item {
            Value::Null => return Err("Cannot read properties of null (reading 'content')".into()),
            Value::String(text) => Cow::Borrowed(text.as_str()),
            Value::Object(_) => instruction_text(item)?,
            _ if !truthy(Some(item)) => continue,
            _ => {
                return Err(format!(
                    "Cannot use 'in' operator to search for 'content' in {}",
                    js_string(item)
                ));
            }
        };
        if !text.is_empty() && !kept.iter().any(|prior| prior.text == text) {
            let options = item
                .get("providerOptions")
                .or_else(|| item.get("experimental_providerMetadata"))
                .unwrap_or(&item["content"]["providerMetadata"]);
            kept.push(Instruction { text, options });
        }
    }
    Ok(kept)
}

fn messages(value: &Value) -> &[Value] {
    match value {
        Value::Array(items) => items,
        other => std::slice::from_ref(other),
    }
}

fn instruction_text(message: &Value) -> Result<Cow<'_, str>, String> {
    let Some(content) = message.get("content") else {
        if message["role"] == "system" {
            return Ok(Cow::Borrowed(""));
        }
        let role = message
            .get("role")
            .map(js_string)
            .unwrap_or_else(|| "undefined".to_owned());
        return Err(format!(
            "Expected role \"system\" but saw {role} for message {}",
            serde_json::to_string_pretty(message).unwrap_or_default()
        ));
    };
    let text = match content {
        Value::String(text) => Cow::Borrowed(text.as_str()),
        Value::Array(parts) => Cow::Owned(
            parts
                .iter()
                .filter(|part| part["type"] == "text" && truthy(part.get("text")))
                .map(|part| js_string(&part["text"]))
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        Value::Object(_) if content["format"] == 2 => {
            Cow::Borrowed(content["content"].as_str().unwrap_or_default())
        }
        Value::Number(_) | Value::Bool(true) if truthy(Some(content)) => {
            return Err(format!(
                "Cannot use 'in' operator to search for 'format' in {}",
                js_string(content)
            ));
        }
        _ => return Err(INVALID_SYSTEM_MESSAGE.into()),
    };
    if message["role"] != "system" || text.is_empty() {
        return Err(INVALID_SYSTEM_MESSAGE.into());
    }
    Ok(text)
}

pub(super) fn provider_request(
    provider: impl Into<AgentProvider>,
    model_id: &str,
    instructions: &[&str],
    turns: &[Turn<'_>],
    streaming: bool,
    tools: &[Value],
) -> Result<WireRequest, FactoryError> {
    let provider = provider.into();
    let api_key = match provider {
        AgentProvider::Native(kind) => kind.api_key(),
        AgentProvider::Chat(chat) => {
            factory_turn::models_dev::api_key(chat.name()).unwrap_or_default()
        }
    };
    provider_request_with_key(
        provider,
        model_id,
        instructions,
        turns,
        streaming,
        tools,
        &api_key,
    )
}

pub(super) fn provider_request_with_key(
    provider: impl Into<AgentProvider>,
    model_id: &str,
    instructions: &[&str],
    turns: &[Turn<'_>],
    streaming: bool,
    tools: &[Value],
    api_key: &str,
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
    let mut exchange = Exchange {
        model: model_id,
        max_tokens: None,
        turns: &rig_turns,
    };
    match provider.into() {
        AgentProvider::Chat(chat) => chat_body(chat, api_key, &exchange, mode),
        AgentProvider::Native(WireKind::OpenAi) => {
            let mut wire = responses_body(api_key, &exchange, mode)?;
            if !tools.is_empty() {
                wire.body["tools"] = Value::Array(tools.to_vec());
                wire.body["tool_choice"] = json!("auto");
            }
            Ok(wire)
        }
        AgentProvider::Native(WireKind::Anthropic) => {
            exchange.max_tokens = Some(factory_turn::complete_text::anthropic_output_cap(model_id));
            anthropic_body(api_key, &exchange, mode)
        }
    }
}

pub(super) fn uses_developer_instructions(model: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if let Some(series) = model.strip_prefix('o') {
        return digits(series.split('-').next().unwrap_or_default());
    }
    let Some(gpt) = model.strip_prefix("gpt-") else {
        return false;
    };
    let (version, variant) = gpt
        .split_once('-')
        .map_or((gpt, None), |(v, name)| (v, Some(name)));
    let (major, minor) = version
        .split_once('.')
        .map_or((version, None), |(a, b)| (a, Some(b)));
    digits(major)
        && major.parse::<u32>().is_ok_and(|n| n >= 5)
        && minor.is_none_or(digits)
        && variant
            .is_none_or(|name| !name.is_empty() && (minor.is_some() || !name.starts_with("chat")))
}

#[test]
fn instruction_roles_match_recorded_openai_requests() {
    for line in include_str!("../../app/tests/fixtures/openai-instruction-roles.jsonl").lines() {
        let [model, role]: [&str; 2] = serde_json::from_str(line).unwrap();
        assert_eq!(
            uses_developer_instructions(model),
            role == "developer",
            "{model}"
        );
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
