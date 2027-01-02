use super::attachment::Attachment;
use super::provider::WireEndpoint;
use super::{AgentProvider, ToolPolicy};
use rig_core::catalog::Catalog;
use rig_core::completion::CacheRetention;
use rig_core::wire::Mode;
use scarlett_core::contracts::provider_registry::js::js_string;
use scarlett_runtime::turn::FactoryError;
use scarlett_runtime::turn::provider::WireRequest;
use scarlett_runtime::turn::rig_boundary::{
    Exchange, Speaker, Turn as RigTurn, anthropic_with_media, chat_body, responses_with_media,
};
use scarlett_runtime::turn::turn_wire::WireKind;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::fmt::Write as _;

pub(super) fn active_tool_definitions(
    input: &Value,
    agent: &Value,
    tool_policy: ToolPolicy,
) -> Option<(Vec<String>, Vec<Value>)> {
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
    let mut registered: Vec<String> = Vec::new();
    if tool_policy == ToolPolicy::Disabled {
        return Some((Vec::new(), definitions));
    }
    let tools = agent.get("tools").and_then(Value::as_object);
    for tool in tools.into_iter().flat_map(|tools| tools.values()) {
        let id = tool.get("id")?.as_str()?;
        if active.as_ref().is_some_and(|names| !names.contains(&id)) {
            continue;
        }
        let mut schema: Value = serde_json::from_str(tool.get("inputSchema")?.as_str()?).ok()?;
        let mut parameters = match schema.get_mut("json") {
            Some(wrapped) => wrapped.take(),
            None => schema,
        };
        if parameters.get("type").is_some_and(|kind| kind.as_str() != Some("object")) || !parameters.is_object() {
            return None;
        }
        parameters["type"] = json!("object");
        parameters["$schema"] = json!("http://json-schema.org/draft-07/schema#");
        if parameters.get("required").is_none() {
            parameters["required"] = json!([]);
        }
        definitions.push(json!({
            "type":"function", "name":id, "description":tool.get("description")?.as_str()?,
            "parameters":parameters,"strict":false
        }));
        registered.push(id.to_owned());
    }
    if agent.get("knowledge").is_some() {
        for tool in crate::units::factory_knowledge_tools::knowledge_tool_definitions() {
            let id = tool.get("id")?.as_str()?;
            if registered.iter().any(|name| name == id) {
                continue;
            }
            if active.as_ref().is_some_and(|names| !names.contains(&id)) {
                continue;
            }
            let mut schema: Value = serde_json::from_str(tool.get("inputSchema")?.as_str()?).ok()?;
            let mut parameters = schema.get_mut("json")?.take();
            parameters["$schema"] = json!("http://json-schema.org/draft-07/schema#");
            if parameters.get("required").is_none() {
                parameters["required"] = json!([]);
            }
            definitions.push(json!({
                "type":"function", "name":id, "description":tool.get("description")?.as_str()?,
                "parameters":parameters,"strict":false
            }));
            registered.push(id.to_owned());
        }
    }
    // Same rule as the runtime registry: the names a model is told are available are exactly
    // the registered tools, in request order and without duplicates.
    let available = match active {
        None => registered,
        Some(names) => {
            let mut available: Vec<String> = Vec::with_capacity(names.len());
            for name in names {
                if registered.iter().any(|registered| registered == name)
                    && !available.iter().any(|listed| listed == name)
                {
                    available.push(name.to_owned());
                }
            }
            available
        }
    };
    Some((available, definitions))
}

#[cfg(test)]
mod active_tool_tests {
    use super::*;

    fn agent() -> Value {
        let tool = |id: &str| {
            json!({
                "id": id,
                "description": "d",
                "inputSchema": json!({"json": {"type":"object","properties":{}}}).to_string(),
            })
        };
        json!({"tools": {"a": tool("alpha"), "b": tool("beta")}})
    }

    #[test]
    fn active_tools_list_only_registered_names_once_in_request_order() {
        let input = json!({"activeTools": ["beta", "ghost", "beta", "alpha"]});
        let agent = agent();
        let (available, definitions) =
            active_tool_definitions(&input, &agent, ToolPolicy::Unspecified).unwrap();
        assert_eq!(available, vec!["beta".to_owned(), "alpha".to_owned()]);
        let defined: Vec<&str> = definitions
            .iter()
            .map(|d| d["name"].as_str().unwrap())
            .collect();
        assert_eq!(defined, ["alpha", "beta"]);
    }

    #[test]
    fn a_stale_active_name_is_never_offered_as_available() {
        let input = json!({"activeTools": ["ghost"]});
        let agent = agent();
        let (available, definitions) =
            active_tool_definitions(&input, &agent, ToolPolicy::Unspecified).unwrap();
        assert!(available.is_empty() && definitions.is_empty());
    }

    #[test]
    fn without_active_tools_every_registered_tool_is_available() {
        let input = json!({});
        let agent = agent();
        let (available, definitions) =
            active_tool_definitions(&input, &agent, ToolPolicy::Unspecified).unwrap();
        assert_eq!(available, vec!["alpha".to_owned(), "beta".to_owned()]);
        assert_eq!(definitions.len(), 2);
    }

    #[test]
    fn knowledge_config_offers_write_tools() {
        let mut agent = agent();
        agent["knowledge"] = json!("main");
        let (available, definitions) =
            active_tool_definitions(&json!({}), &agent, ToolPolicy::Unspecified).unwrap();
        for name in ["knowledge_page", "knowledge_note", "knowledge_sequence", "knowledge_pin"] {
            assert!(available.iter().any(|listed| listed == name), "{name}");
            assert!(definitions.iter().any(|d| d["name"] == name), "{name}");
        }
    }

    #[test]
    fn without_knowledge_config_no_write_tools() {
        let (available, _) =
            active_tool_definitions(&json!({}), &agent(), ToolPolicy::Unspecified).unwrap();
        assert!(!available.iter().any(|listed| listed.starts_with("knowledge_")));
    }

    #[test]
    fn disabled_policy_offers_nothing() {
        let input = json!({"activeTools": ["alpha"]});
        let agent = agent();
        let (available, definitions) =
            active_tool_definitions(&input, &agent, ToolPolicy::Disabled).unwrap();
        assert!(available.is_empty() && definitions.is_empty());
    }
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
    File(Attachment<'a>),
}

impl Part<'_> {
    pub(super) fn text(&self) -> Option<&str> {
        match self {
            Part::Text(text) => Some(text.as_ref()),
            Part::File(_) => None,
        }
    }

    fn upstream(&self, role: &str) -> Option<Cow<'_, str>> {
        match self {
            Part::Text(text) => Some(Cow::Borrowed(text.as_ref())),
            Part::File(file) if role == "user" => Some(Cow::Owned(format!(
                "[Attachment unavailable: {}]",
                file.name.unwrap_or(file.mime)
            ))),
            Part::File(_) => None,
        }
    }
}

#[derive(Clone)]
pub(super) struct Turn<'a> {
    pub(super) role: &'a str,
    pub(super) parts: Vec<Part<'a>>,
    pub(super) metadata: Option<&'a Value>,
}

impl<'a> Turn<'a> {
    pub(super) fn from_text(role: &'a str, text: &'a str) -> Self {
        Turn {
            role,
            parts: vec![Part::Text(Cow::Borrowed(text))],
            metadata: None,
        }
    }

    pub(super) fn has_images(&self) -> bool {
        self.role == "user"
            && self.parts.iter().any(|part| {
                matches!(part, Part::File(file) if file.mime.starts_with("image/"))
            })
    }

    pub(super) fn has_files(&self) -> bool {
        self.visible_parts().any(|part| matches!(part, Part::File(_)))
    }

    fn visible_parts(&self) -> impl Iterator<Item = &Part<'a>> {
        self.parts
            .iter()
            .filter(|p| !matches!(p, Part::File(file) if file.older_data && file.data.is_empty()))
    }

    pub(super) fn retries_attachment(&self) -> bool {
        self.role == "user"
            && self.visible_parts().any(|part| match part {
                Part::File(file) => file.retries_as_text(),
                Part::Text(_) => false,
            })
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
}

pub(super) fn parse_turns(input: &Value) -> Turns<'_> {
    let mut turns = match input.get("context") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::String(text)) if text.is_empty() => Vec::new(),
        Some(Value::String(text)) => vec![Turn::from_text("user", text)],
        Some(Value::Array(messages)) if messages.is_empty() => Vec::new(),
        Some(Value::Array(messages)) => match parse_message_array(messages) {
            Turns::Native(turns) => turns,
            other => return other,
        },
        _ => return Turns::Invalid,
    };
    let messages = match input.get("messages") {
        None if !turns.is_empty() => return Turns::Native(turns),
        Some(Value::String(text)) if text.is_empty() => Turns::EmptyMessages,
        Some(Value::String(text)) => Turns::Native(vec![Turn::from_text("user", text)]),
        Some(Value::Array(messages)) => parse_message_array(messages),
        _ => Turns::Invalid,
    };
    match messages {
        Turns::Native(messages) => {
            turns.extend(messages);
            Turns::Native(turns)
        }
        other => other,
    }
}

pub(super) fn parse_message_array(messages: &[Value]) -> Turns<'_> {
    if messages.is_empty() {
        return Turns::EmptyMessages;
    }
    if messages
        .iter()
        .any(|message| !message.is_string() && message.get("role").and_then(Value::as_str).is_none())
    {
        return Turns::Invalid;
    }
    if let Some(message) = messages.iter().find_map(integer_content_error) {
        return Turns::Failed(message);
    }
    let mut turns = Vec::with_capacity(messages.len());
    for message in messages {
        if let Some(text) = message.as_str() {
            turns.push(Turn::from_text("user", text));
            continue;
        }
        let raw_role = message["role"].as_str().unwrap_or_default();
        let role = match raw_role {
            "system" | "user" | "assistant" => raw_role,
            "tool" => "assistant",
            _ => return Turns::Failed(format!("Unsupported role: {raw_role}")),
        };
        let Some(content) = message.get("content").or_else(|| message.get("parts")) else {
            turns.push(Turn { role, parts: Vec::new(), metadata: message.get("metadata") });
            continue;
        };
        match parse_content(content, role) {
            Ok(parts) => turns.push(Turn { role, parts, metadata: message.get("metadata") }),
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
            Some(kind @ ("image" | "file")) => {
                if role == "system" {
                    if kind == "image" {
                        return Err(Turns::Failed(INVALID_SYSTEM_MESSAGE.to_owned()));
                    }
                    continue;
                }
                let file = Attachment::parse(part, kind == "image").map_err(Turns::Failed)?;
                if kind != "image" || !file.data.is_empty() {
                    native.push(Part::File(file));
                }
            }
            _ => continue,
        }
    }
    if role == "user" {
        return Ok(native);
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

#[derive(Clone, Copy, Default)]
pub(super) struct CacheContext<'a> {
    pub(super) model_id: &'a str,
    pub(super) thread_id: Option<&'a str>,
    pub(super) resource_id: Option<&'a str>,
    pub(super) explicit_key: Option<&'a str>,
    pub(super) allow_anthropic_top_up: bool,
}

const MAX_ANTHROPIC_CACHE_BREAKPOINTS: usize = 4;
const MAX_OPENAI_CACHE_KEY_LEN: usize = 64;

fn hash_cache_key(prefix: &str, parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part.as_bytes());
    }
    let digest = hasher.finalize();
    let mut key = String::with_capacity(prefix.len() + 32);
    key.push_str(prefix);
    for byte in &digest[..16] {
        let _ = write!(&mut key, "{byte:02x}");
    }
    key
}

fn bound_ascii_cache_key(raw: &str, hash_parts: &[&str]) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() <= MAX_OPENAI_CACHE_KEY_LEN
        && trimmed.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Some(trimmed.to_owned());
    }
    Some(hash_cache_key("scarlett:k:", hash_parts))
}

pub(super) fn openai_prompt_cache_key(
    resource_id: Option<&str>,
    thread_id: Option<&str>,
) -> Option<String> {
    let resource = resource_id.map(str::trim).filter(|value| !value.is_empty());
    let thread = thread_id.map(str::trim).filter(|value| !value.is_empty());
    match (resource, thread) {
        (Some(resource), Some(thread)) => {
            let candidate = format!("scarlett:{resource}:{thread}");
            bound_ascii_cache_key(&candidate, &["agent-cache-v1", resource, thread])
        }
        (None, Some(thread)) => {
            let candidate = format!("scarlett:{thread}");
            bound_ascii_cache_key(&candidate, &["agent-cache-v1", "", thread])
        }
        (Some(resource), None) => {
            let candidate = format!("scarlett:{resource}");
            bound_ascii_cache_key(&candidate, &["agent-cache-v1", resource, ""])
        }
        (None, None) => None,
    }
}

fn gpt_version(model: &str) -> Option<(u32, u32)> {
    let rest = model
        .trim()
        .strip_prefix("openai/")
        .unwrap_or(model.trim())
        .to_ascii_lowercase();
    let version = rest.strip_prefix("gpt-")?;
    let token = version.split('-').next()?;
    let mut parts = token.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts
        .next()
        .map_or(Some(0), |part| part.parse::<u32>().ok())?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor))
}

pub(super) fn apply_openai_cache(model_id: &str, cache_key: Option<&str>, body: &mut Value) {
    let Some(object) = body.as_object_mut() else {
        return;
    };
    let is_responses = object.contains_key("input") && !object.contains_key("messages");
    if !object.contains_key("prompt_cache_key")
        && let Some(key) = cache_key.and_then(|key| bound_ascii_cache_key(key, &["explicit", key]))
    {
        object.insert("prompt_cache_key".to_owned(), Value::String(key));
    }
    if object.contains_key("prompt_cache_options") || object.contains_key("prompt_cache_retention")
    {
        return;
    }
    let bare_model = model_id
        .trim()
        .strip_prefix("openai/")
        .unwrap_or(model_id.trim());
    let spec = Catalog::builtin()
        .resolve(&format!("openai/{bare_model}"))
        .ok()
        .map(|resolved| resolved.spec);
    let version = gpt_version(bare_model);
    let uses_options = match spec {
        Some(spec) => spec.compat.prompt_cache_options,
        None => version.is_some_and(|version| version >= (5, 6)),
    };
    let supports_long = match spec {
        Some(spec) => spec.caching.retention.contains(&CacheRetention::Long),
        None => version.is_some_and(|version| version == (4, 1) || version.0 >= 5),
    };
    if !supports_long {
        return;
    }
    if uses_options {
        if is_responses {
            object.insert("prompt_cache_options".to_owned(), json!({"ttl": "12h"}));
        }
    } else {
        object.insert(
            "prompt_cache_retention".to_owned(),
            Value::String("24h".to_owned()),
        );
    }
}

fn count_anthropic_breakpoints(body: &Value) -> usize {
    let mut count = 0;
    if let Some(tools) = body.get("tools").and_then(Value::as_array) {
        count += tools
            .iter()
            .filter(|tool| tool.get("cache_control").is_some())
            .count();
    }
    if let Some(system) = body.get("system").and_then(Value::as_array) {
        count += system
            .iter()
            .filter(|block| block.get("cache_control").is_some())
            .count();
    }
    if let Some(messages) = body.get("messages").and_then(Value::as_array) {
        for message in messages {
            if let Some(parts) = message.get("content").and_then(Value::as_array) {
                count += parts
                    .iter()
                    .filter(|part| part.get("cache_control").is_some())
                    .count();
            }
        }
    }
    count
}

fn is_cacheable_anthropic_block(block: &Value) -> bool {
    let Some(object) = block.as_object() else {
        return false;
    };
    match object.get("type").and_then(Value::as_str) {
        Some("thinking" | "redacted_thinking") => false,
        Some("text") => object
            .get("text")
            .and_then(Value::as_str)
            .is_some_and(|text| !text.is_empty()),
        _ => true,
    }
}

fn apply_anthropic_auto_cache(body: &mut Value, allow_top_up: bool) {
    let mut count = count_anthropic_breakpoints(body);
    if count > 0 && !allow_top_up {
        return;
    }
    if count < MAX_ANTHROPIC_CACHE_BREAKPOINTS
        && let Some(tool) = body
            .get_mut("tools")
            .and_then(Value::as_array_mut)
            .and_then(|tools| tools.last_mut())
            .filter(|tool| tool.is_object() && tool.get("cache_control").is_none())
    {
        tool["cache_control"] = json!({"type": "ephemeral"});
        count += 1;
    }
    if count < MAX_ANTHROPIC_CACHE_BREAKPOINTS
        && let Some(block) = body
            .get_mut("system")
            .and_then(Value::as_array_mut)
            .and_then(|blocks| blocks.last_mut())
            .filter(|block| block.is_object() && block.get("cache_control").is_none())
    {
        block["cache_control"] = json!({"type": "ephemeral"});
        count += 1;
    }
    if count >= MAX_ANTHROPIC_CACHE_BREAKPOINTS {
        return;
    }
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    let Some(last_user_idx) = messages
        .iter()
        .rposition(|message| message.get("role").and_then(Value::as_str) == Some("user"))
    else {
        return;
    };
    if last_user_idx == 0 {
        return;
    }
    for message in messages[..last_user_idx].iter_mut().rev() {
        let Some(content) = message.get_mut("content") else {
            continue;
        };
        match content {
            Value::Array(blocks) => {
                if let Some(block) = blocks
                    .iter_mut()
                    .rev()
                    .find(|block| is_cacheable_anthropic_block(block))
                {
                    if block.get("cache_control").is_none() {
                        block["cache_control"] = json!({"type": "ephemeral"});
                    }
                    break;
                }
            }
            Value::String(text) if !text.is_empty() => {
                let text = std::mem::take(text);
                *content = json!([{
                    "type": "text",
                    "text": text,
                    "cache_control": {"type": "ephemeral"}
                }]);
                break;
            }
            _ => {}
        }
    }
}

pub(super) fn apply_cache(
    provider: WireKind,
    system: &[Instruction<'_>],
    cache: CacheContext<'_>,
    body: &mut Value,
) -> Vec<Value> {
    let mut warnings = Vec::new();
    let mut count = 0;
    let blocks = match provider {
        WireKind::OpenAi => body.get_mut("input"),
        WireKind::Anthropic => body.get_mut("system"),
    };
    if let Some(blocks) = blocks.and_then(Value::as_array_mut) {
        for (block, instruction) in blocks.iter_mut().zip(system) {
            let options = instruction.options;
            match provider {
                WireKind::OpenAi => {
                    if let Some(content) = block.get_mut("content") {
                        scarlett_runtime::turn::responses_continuation::set_system_breakpoint(
                            content, options,
                        );
                    }
                }
                WireKind::Anthropic => {
                    let provider = &options["anthropic"];
                    let cache = provider
                        .get("cacheControl")
                        .filter(|v| !v.is_null())
                        .or_else(|| provider.get("cache_control"));
                    let Some(cache) = cache.filter(|v| v.is_object()) else {
                        continue;
                    };
                    count += 1;
                    if count <= MAX_ANTHROPIC_CACHE_BREAKPOINTS {
                        block["cache_control"] = cache.clone();
                    } else {
                        warnings.push(json!({"type":"unsupported","feature":"cacheControl breakpoint limit",
                            "details":format!("Maximum 4 cache breakpoints exceeded (found {count}). This breakpoint will be ignored.")}));
                    }
                }
            }
        }
        if matches!(provider, WireKind::Anthropic) && count > 0 && cache.allow_anthropic_top_up {
            for block in blocks.iter_mut().skip(system.len()) {
                if let Some(object) = block.as_object_mut() {
                    object.remove("cache_control");
                }
            }
        }
    }
    match provider {
        WireKind::OpenAi => {
            let key = cache
                .explicit_key
                .and_then(|key| bound_ascii_cache_key(key, &["explicit", key]))
                .or_else(|| openai_prompt_cache_key(cache.resource_id, cache.thread_id));
            apply_openai_cache(cache.model_id, key.as_deref(), body);
        }
        WireKind::Anthropic if count == 0 => {
            apply_anthropic_auto_cache(body, cache.allow_anthropic_top_up);
        }
        WireKind::Anthropic => {}
    }
    warnings
}

pub(super) fn instructions<'a>(
    input: &'a Value,
    agent: &'a Value,
) -> Result<Vec<Instruction<'a>>, String> {
    let source = input
        .get("instructions")
        .filter(|v| !v.is_null() && v.as_str() != Some(""))
        .unwrap_or(&agent["instructions"]);
    let mut kept: Vec<Instruction<'a>> = Vec::new();
    for item in messages(source).iter().flat_map(messages) {
        let text = match item {
            Value::Null => return Err("Cannot read properties of null (reading 'content')".into()),
            Value::String(text) => Cow::Borrowed(text.as_str()),
            Value::Object(_) => instruction_text(item)?,
            Value::Bool(false) => continue,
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
    for text in agent["resolvedSkillInstructions"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        if !kept.iter().any(|prior| prior.text == text) {
            kept.push(Instruction { text: Cow::Borrowed(text), options: &Value::Null });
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
                .filter(|part| part["type"] == "text")
                .filter_map(|part| part["text"].as_str())
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        Value::Object(_) if content["format"] == 2 => {
            Cow::Borrowed(content["content"].as_str().unwrap_or_default())
        }
        Value::Number(_) | Value::Bool(true) => {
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
    key_override: Option<&str>,
) -> Result<WireRequest, FactoryError> {
    let provider = provider.into();
    let api_key = key_override
        .map(str::to_owned)
        .unwrap_or_else(|| match provider {
            AgentProvider::Native(kind) => kind.api_key(),
            AgentProvider::Chat(chat) => {
                scarlett_runtime::turn::models_dev::api_key(chat.name()).unwrap_or_default()
            }
        });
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

fn replace_chat_images(body: &mut Value, images: &[(String, Value)]) {
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    let mut image_index = 0;
    for message in messages
        .iter_mut()
        .filter(|message| message["role"] == "user")
    {
        let Some(content) = message.get_mut("content") else {
            continue;
        };
        match content {
            Value::String(text) => {
                let mut parts = Vec::new();
                let mut remainder = std::mem::take(text);
                while let Some((marker, image)) = images.get(image_index) {
                    let Some((before, after)) = remainder.split_once(marker) else {
                        break;
                    };
                    if !before.is_empty() {
                        parts.push(json!({"type":"text","text":before}));
                    }
                    parts.push(image.clone());
                    remainder = after.to_owned();
                    image_index += 1;
                }
                if parts.is_empty() {
                    *text = remainder;
                } else {
                    if !remainder.is_empty() {
                        parts.push(json!({"type":"text","text":remainder}));
                    }
                    *content = Value::Array(parts);
                }
            }
            Value::Array(parts) => {
                for part in parts {
                    if part["text"].as_str().is_some_and(|text| {
                        images
                            .get(image_index)
                            .is_some_and(|(marker, _)| marker == text)
                    }) {
                        *part = images[image_index].1.clone();
                        image_index += 1;
                    }
                }
            }
            _ => {}
        }
    }
}

fn chat_image_marker(
    part: &Part<'_>,
    provider: AgentProvider,
    turns: &[Turn<'_>],
    marker_id: &mut u64,
) -> Option<(String, Value)> {
    let Part::File(file) = part else {
        return None;
    };
    if !matches!(provider, AgentProvider::Chat(_)) {
        return None;
    }
    let image = file.chat_image_url()?;
    let marker = loop {
        let candidate = format!("\u{e000}scarlett-attachment-{}\u{e001}", *marker_id);
        *marker_id += 1;
        if turns.iter().all(|turn| {
            turn.parts
                .iter()
                .all(|part| !part.text().is_some_and(|text| text.contains(&candidate)))
        }) {
            break candidate;
        }
    };
    Some((marker, image))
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
    let provider = provider.into();
    let has_files = turns
        .iter()
        .any(|t| t.parts.iter().any(|p| matches!(p, Part::File(_))));
    let mut pdf_names = Vec::new();
    let mut media = Vec::new();
    let mut chat_images = Vec::new();
    let mut marker_id = 0;
    let mut upstream = Vec::with_capacity(turns.len());
    for turn in turns {
        let mut parts = Vec::with_capacity(turn.parts.len());
        let mixed = turn.parts.iter().any(|part| matches!(part, Part::File(_)));
        for part in turn.visible_parts() {
            let Some(text) = part.upstream(turn.role) else {
                continue;
            };
            if mixed && text.trim().is_empty() {
                continue;
            }
            if has_files && turn.role == "user" {
                media.push(match part {
                    Part::Text(_) => None,
                    Part::File(file) => {
                        let content = file.content(provider)?;
                        if content.is_some() && file.mime == "application/pdf" {
                            pdf_names.push(file.name.map_or_else(
                                || format!("part-{}.pdf", parts.len()),
                                str::to_owned,
                            ));
                        }
                        content
                    }
                });
            }
            let text = if let Some((marker, image)) =
                chat_image_marker(part, provider, turns, &mut marker_id)
            {
                chat_images.push((marker.clone(), image));
                Cow::Owned(marker)
            } else {
                text
            };
            parts.push(text);
        }
        if !parts.is_empty() || !mixed {
            upstream.push((speaker(turn.role), parts));
        }
    }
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
    match provider {
        AgentProvider::Chat(chat) => {
            let mut wire = chat_body(chat, api_key, &exchange, mode)?;
            replace_chat_images(&mut wire.body, &chat_images);
            Ok(wire)
        }
        AgentProvider::Native(WireKind::OpenAi) => {
            let mut wire = responses_with_media(api_key, &exchange, mode, media.into_iter())?;
            if !pdf_names.is_empty()
                && let Some(input) = wire.body["input"].as_array_mut()
            {
                let files = input
                    .iter_mut()
                    .filter_map(|item| item["content"].as_array_mut())
                    .flatten()
                    .filter(|p| p["type"] == "input_file");
                for (part, name) in files.zip(pdf_names) {
                    part["filename"] = Value::String(name);
                }
            }
            if !tools.is_empty() {
                wire.body["tools"] = Value::Array(tools.to_vec());
                wire.body["tool_choice"] = json!("auto");
            }
            Ok(wire)
        }
        AgentProvider::Native(WireKind::Anthropic) => {
            exchange.max_tokens =
                Some(scarlett_runtime::turn::provider_reply::anthropic_output_cap(model_id));
            anthropic_with_media(api_key, &exchange, mode, media.into_iter())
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
fn chat_provider_images_are_forwarded_as_image_url_parts() {
    let input = json!({"messages":[{"role":"user","content":[
        {"type":"text","text":"Describe this."},
        {"type":"image","mediaType":"image/png","image":"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="}
    ]}]});
    let Turns::Native(turns) = parse_turns(&input) else {
        panic!("chat image request should parse");
    };
    let wire = provider_request_with_key(
        AgentProvider::Chat(super::ChatProvider::Mistral),
        "mistral-small-latest",
        &[],
        &turns,
        false,
        &[],
        "oracle",
    )
    .unwrap();
    assert_eq!(
        wire.body["messages"][0]["content"],
        json!([
            {"type":"text","text":"Describe this."},
            {"type":"image_url","image_url":{"url":"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="}}
        ])
    );
}

#[test]
fn chat_provider_images_preserve_text_and_multiple_image_order() {
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    let input = json!({"messages":[{"role":"user","content":[
        {"type":"text","text":"first"},
        {"type":"image","mediaType":"image/png","image":png},
        {"type":"text","text":"middle"},
        {"type":"image","mediaType":"image/png","image":png},
        {"type":"text","text":"last"}
    ]},{"role":"user","content":[
        {"type":"text","text":"second turn"},
        {"type":"image","mediaType":"image/png","image":png}
    ]}]});
    let Turns::Native(turns) = parse_turns(&input) else {
        panic!("chat image request should parse");
    };
    let wire = provider_request_with_key(
        AgentProvider::Chat(super::ChatProvider::Mistral),
        "mistral-small-latest",
        &[],
        &turns,
        false,
        &[],
        "oracle",
    )
    .unwrap();
    assert_eq!(
        wire.body["messages"][0]["content"],
        json!([
            {"type":"text","text":"first"},
            {"type":"image_url","image_url":{"url":format!("data:image/png;base64,{png}")}},
            {"type":"text","text":"middle"},
            {"type":"image_url","image_url":{"url":format!("data:image/png;base64,{png}")}},
            {"type":"text","text":"last"}
        ])
    );
    assert_eq!(
        wire.body["messages"][1]["content"],
        json!([
            {"type":"text","text":"second turn"},
            {"type":"image_url","image_url":{"url":format!("data:image/png;base64,{png}")}}
        ])
    );
}

#[test]
fn unknown_message_parts_are_ignored_without_dropping_adjacent_text() {
    let input = json!({"messages":[{"role":"user","content":[
        {"type":"text","text":"before"},
        {"type":"audio","data":"unhandled"},
        {"type":"text","text":"after"}
    ]}]});
    let Turns::Native(turns) = parse_turns(&input) else {
        panic!("unknown AIV5 parts are ignored");
    };
    assert_eq!(turns[0].text(), "before\nafter");
}

#[test]
fn attachment_requests_match_original() {
    let mut checked = 0;
    for line in include_str!("../../../../tests/fixtures/agent-attachments.jsonl").lines() {
        let case: Value = serde_json::from_str(line).unwrap();
        let input = &case["input"];
        let (provider, model) = input["model"].as_str().unwrap().split_once('/').unwrap();
        let kind = match provider {
            "openai" => WireKind::OpenAi,
            "anthropic" => WireKind::Anthropic,
            _ => unreachable!(),
        };
        let Turns::Native(turns) = parse_turns(input) else {
            panic!("rejected {}", case["name"]);
        };
        let wire = provider_request_with_key(
            kind,
            model,
            &[input["instructions"].as_str().unwrap()],
            &turns,
            false,
            &[],
            "oracle",
        )
        .unwrap();
        assert_eq!(wire.body, case["request"], "{}", case["name"]);
        checked += 1;
    }
    assert_eq!(checked, 17);
}

#[test]
fn instruction_roles_match_recorded_openai_requests() {
    for line in include_str!("../../../../tests/fixtures/openai-instruction-roles.jsonl").lines() {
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
    json!({
        "id":uuid::Uuid::new_v4().to_string(),
        "role":turn.role,
        "createdAt":created_at,
        "content":stored_message_content(turn, created_at)
    })
}

pub(super) fn stored_message_content(turn: &Turn<'_>, created_at: i64) -> Value {
    let mut attachments = Vec::new();
    let mut unavailable = Vec::new();
    let parts: Vec<Value> = turn
        .visible_parts()
        .map(|part| match part {
            Part::Text(text) => {
                json!({"type":"text","text":&**text,"createdAt":created_at})
            }
            Part::File(file) => {
                if file.external() && file.image_url().is_none() && turn.role == "user" {
                    unavailable.push(&file.data);
                }
                if !file.older_data {
                    attachments.push(json!({"contentType":file.mime,"url":file.data}));
                }
                file.message_part(json!({"createdAt":created_at,"mimeType":file.mime}))
            }
        })
        .collect();
    let mut content = json!({"format":2,"parts":parts});
    if turn.parts.iter().any(|part| part.text().is_some())
        && !turn
            .parts
            .iter()
            .any(|p| matches!(p, Part::File(file) if file.older_data))
    {
        content["content"] = json!(turn.text());
    }
    if let Some(metadata) = turn.metadata {
        content["metadata"] = metadata.clone();
    }
    if !unavailable.is_empty() {
        if turn.metadata.is_none() || turn.metadata.is_some_and(Value::is_object) {
            let mut metadata = scarlett_runtime::settings::js::spread(content.get("metadata"));
            let mut scarlett = scarlett_runtime::settings::js::spread(metadata.get("scarlett"));
            scarlett.insert("unavailableAttachments".into(), json!(unavailable));
            metadata.insert("scarlett".into(), Value::Object(scarlett));
            content["metadata"] = Value::Object(metadata);
        } else {
            content["scarlett"] = json!({"unavailableAttachments": unavailable});
        }
    }
    if !attachments.is_empty() {
        content["experimental_attachments"] = Value::Array(attachments);
    }
    content
}

pub(super) fn turn_messages(turns: &[Turn<'_>], created_at: i64) -> Vec<Value> {
    turns
        .iter()
        .filter(|turn| turn.role != "system")
        .map(|turn| {
            let content: Vec<Value> = turn.visible_parts()
                .map(|part| match part {
                    Part::Text(text) => {
                        json!({"type":"text","text":&**text,"providerOptions":{"scarlett":{"createdAt":created_at}}})
                    }
                    Part::File(file) => file.message_part(json!({
                        "mediaType":file.mime,
                        "providerOptions":{"scarlett":{"createdAt":created_at}}
                    })),
                })
                .collect();
            let mut message = json!({"role":turn.role,"content":content});
            if let Some(metadata) = turn.metadata {
                message["metadata"] = metadata.clone();
            }
            message
        })
        .collect()
}

#[cfg(test)]
mod cache_tests {
    use super::*;

    #[test]
    fn anthropic_auto_cache_marks_last_tool_system_and_history_non_thinking_block() {
        let mut body = json!({
            "model": "claude-sonnet-4-5",
            "tools": [
                {"name": "tool_a", "input_schema": {"type": "object"}},
                {"name": "tool_b", "input_schema": {"type": "object"}}
            ],
            "system": [
                {"type": "text", "text": "Static base."},
                {"type": "text", "text": "Additional context."}
            ],
            "messages": [
                {"role": "user", "content": [{"type": "text", "text": "First question"}]},
                {"role": "assistant", "content": [
                    {"type": "text", "text": "Earlier answer"},
                    {"type": "thinking", "thinking": "internal thoughts"},
                    {"type": "redacted_thinking", "data": "opaque"}
                ]},
                {"role": "user", "content": [{"type": "text", "text": "Follow-up"}]}
            ]
        });
        let warnings = apply_cache(
            WireKind::Anthropic,
            &[],
            CacheContext {
                model_id: "claude-sonnet-4-5",
                ..CacheContext::default()
            },
            &mut body,
        );
        assert!(warnings.is_empty());
        assert!(body["tools"][0].get("cache_control").is_none());
        assert_eq!(
            body["tools"][1]["cache_control"],
            json!({"type": "ephemeral"})
        );
        assert!(body["system"][0].get("cache_control").is_none());
        assert_eq!(
            body["system"][1]["cache_control"],
            json!({"type": "ephemeral"})
        );
        assert_eq!(
            body["messages"][1]["content"][0]["cache_control"],
            json!({"type": "ephemeral"})
        );
        assert!(
            body["messages"][1]["content"][1]
                .get("cache_control")
                .is_none()
        );
        assert!(
            body["messages"][1]["content"][2]
                .get("cache_control")
                .is_none()
        );
        assert!(
            body["messages"][2]["content"][0]
                .get("cache_control")
                .is_none()
        );
        assert_eq!(count_anthropic_breakpoints(&body), 3);
    }

    #[test]
    fn anthropic_auto_cache_respects_explicit_caller_breakpoints() {
        let explicit = json!({"anthropic": {"cacheControl": {"type": "ephemeral", "ttl": "1h"}}});
        let system = [Instruction {
            text: Cow::Borrowed("Static"),
            options: &explicit,
        }];
        let mut body = json!({
            "tools": [{"name": "tool_a", "input_schema": {"type": "object"}}],
            "system": [{"type": "text", "text": "Static"}],
            "messages": [
                {"role": "user", "content": [{"type": "text", "text": "Turn 1"}]},
                {"role": "assistant", "content": [{"type": "text", "text": "Reply 1"}]},
                {"role": "user", "content": [{"type": "text", "text": "Turn 2"}]}
            ]
        });
        let warnings = apply_cache(
            WireKind::Anthropic,
            &system,
            CacheContext {
                model_id: "claude-sonnet-4-5",
                ..CacheContext::default()
            },
            &mut body,
        );
        assert!(warnings.is_empty());
        assert_eq!(
            body["system"][0]["cache_control"],
            json!({"type": "ephemeral", "ttl": "1h"})
        );
        assert!(body["tools"][0].get("cache_control").is_none());
        assert!(
            body["messages"][1]["content"][0]
                .get("cache_control")
                .is_none()
        );
    }

    #[test]
    fn anthropic_auto_cache_tops_up_memory_static_breakpoint_within_four_limit() {
        let mut body = json!({
            "tools": [{"name": "tool_a", "input_schema": {"type": "object"}}],
            "system": [
                {"type": "text", "text": "Static instructions", "cache_control": {"type": "ephemeral"}},
                {"type": "text", "text": "<observations>dynamic</observations>"}
            ],
            "messages": [
                {"role": "user", "content": [{"type": "text", "text": "First"}]},
                {"role": "assistant", "content": [{"type": "text", "text": "Second"}]},
                {"role": "user", "content": [{"type": "text", "text": "Third"}]}
            ]
        });
        let warnings = apply_cache(
            WireKind::Anthropic,
            &[],
            CacheContext {
                model_id: "claude-sonnet-4-5",
                allow_anthropic_top_up: true,
                ..CacheContext::default()
            },
            &mut body,
        );
        assert!(warnings.is_empty());
        assert_eq!(
            body["tools"][0]["cache_control"],
            json!({"type": "ephemeral"})
        );
        assert_eq!(
            body["system"][0]["cache_control"],
            json!({"type": "ephemeral"})
        );
        assert_eq!(
            body["system"][1]["cache_control"],
            json!({"type": "ephemeral"})
        );
        assert_eq!(
            body["messages"][1]["content"][0]["cache_control"],
            json!({"type": "ephemeral"})
        );
        assert_eq!(count_anthropic_breakpoints(&body), 4);
    }

    #[test]
    fn openai_responses_and_chat_caching_select_retention_and_bounded_keys() {
        let mut responses_56 = json!({"model": "gpt-5.6", "input": []});
        apply_cache(
            WireKind::OpenAi,
            &[],
            CacheContext {
                model_id: "gpt-5.6",
                resource_id: Some("res-1"),
                thread_id: Some("thread-1"),
                ..CacheContext::default()
            },
            &mut responses_56,
        );
        assert_eq!(
            responses_56["prompt_cache_key"],
            json!("scarlett:res-1:thread-1")
        );
        assert_eq!(responses_56["prompt_cache_options"], json!({"ttl": "12h"}));
        assert!(responses_56.get("prompt_cache_retention").is_none());

        let mut responses_62 = json!({"model": "gpt-6.2-sol", "input": []});
        apply_openai_cache("gpt-6.2-sol", Some("scarlett:k"), &mut responses_62);
        assert_eq!(responses_62["prompt_cache_options"], json!({"ttl": "12h"}));
        assert!(responses_62.get("prompt_cache_retention").is_none());

        let mut chat_56 = json!({"model": "gpt-5.6", "messages": []});
        apply_openai_cache("gpt-5.6", Some("scarlett:chat-56"), &mut chat_56);
        assert_eq!(chat_56["prompt_cache_key"], json!("scarlett:chat-56"));
        assert!(chat_56.get("prompt_cache_options").is_none());
        assert!(chat_56.get("prompt_cache_retention").is_none());

        let mut responses_54 = json!({"model": "gpt-5.4", "input": []});
        apply_openai_cache("gpt-5.4", Some("scarlett:54"), &mut responses_54);
        assert_eq!(responses_54["prompt_cache_retention"], json!("24h"));
        assert!(responses_54.get("prompt_cache_options").is_none());

        let mut chat_41 = json!({"model": "gpt-4.1", "messages": []});
        apply_openai_cache("gpt-4.1", Some("scarlett:41"), &mut chat_41);
        assert_eq!(chat_41["prompt_cache_retention"], json!("24h"));
        assert!(chat_41.get("prompt_cache_options").is_none());

        let mut responses_4o = json!({"model": "gpt-4o-mini", "input": []});
        apply_openai_cache("gpt-4o-mini", Some("scarlett:4o"), &mut responses_4o);
        assert_eq!(responses_4o["prompt_cache_key"], json!("scarlett:4o"));
        assert!(responses_4o.get("prompt_cache_retention").is_none());
        assert!(responses_4o.get("prompt_cache_options").is_none());

        let mut preserved = json!({
            "model": "gpt-5.4",
            "input": [],
            "prompt_cache_key": "caller-key",
            "prompt_cache_retention": "in_memory"
        });
        apply_openai_cache("gpt-5.4", Some("auto-key"), &mut preserved);
        assert_eq!(preserved["prompt_cache_key"], json!("caller-key"));
        assert_eq!(preserved["prompt_cache_retention"], json!("in_memory"));
    }

    #[test]
    fn openai_prompt_cache_key_is_bounded_ascii_and_deterministic() {
        let long_resource = "r".repeat(48);
        let long_thread = "t".repeat(48);
        let key_a = openai_prompt_cache_key(Some(&long_resource), Some(&long_thread)).unwrap();
        let key_b = openai_prompt_cache_key(Some(&long_resource), Some(&long_thread)).unwrap();
        assert_eq!(key_a, key_b);
        assert!(key_a.len() <= MAX_OPENAI_CACHE_KEY_LEN);
        assert!(key_a.bytes().all(|byte| byte.is_ascii_graphic()));

        let non_ascii = openai_prompt_cache_key(Some("org"), Some("héllo world")).unwrap();
        assert!(non_ascii.len() <= MAX_OPENAI_CACHE_KEY_LEN);
        assert!(non_ascii.bytes().all(|byte| byte.is_ascii_graphic()));
        assert!(openai_prompt_cache_key(None, None).is_none());
    }
}
