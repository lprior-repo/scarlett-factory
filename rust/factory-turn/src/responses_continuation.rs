//! The OpenAI Responses follow-up request: the input items one prompt converts
//! to, and the tool list that goes with it. Shapes follow the shipped
//! `convertToOpenAIResponsesInput$1` in `@mastra/core`'s `netlify-BT7R5zDf.js`,
//! the converter the live Responses model calls, with `store` on: assistant text
//! is a plain string (or an `item_reference` where the model can resolve it),
//! client tool calls are inline, tool outputs are `function_call_output` items,
//! and tool-approval answers are `mcp_approval_response` items, preceded by an
//! `item_reference` when there is no previous response id.
//! Not converted: provider-executed and special tools (`tool_search`, `local_shell`,
//! `shell`, `apply_patch`, `computer`). A grep of Scarlett's sources (excluding
//! `node_modules`, `dist`, docs and JSON snapshots) finds no registration of any
//! of them. Text file parts and inline bytes without a media subtype are explicit
//! errors; detecting the subtype from bytes is not ported.
//! The vectors in `tests/data/responses_continuation_vectors.jsonl` were
//! generated from that converter itself.
//! `store` is fixed on and `hasConversation` is fixed off: the live default is
//! `store: true`, and `conversation` is never set by Scarlett (grep of its sources
//! finds no `conversation` provider option). The `item_reference` branch therefore
//! depends only on the previous response id.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};

use crate::FactoryError;
use crate::provider::WireRequest;

/// How the model's system messages are sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemMessageMode {
    /// The `system` role.
    System,
    /// The `developer` role.
    Developer,
    /// Dropped, with a warning.
    Remove,
}

/// The request facts the conversion depends on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConversionOptions {
    /// Reasoning models only reference assistant text that follows a reasoning item.
    pub is_reasoning_model: bool,
    /// With a previous response id the server already holds the prior items, so
    /// reasoning items are not resent and complete parallel groups collapse.
    pub has_previous_response_id: bool,
    /// The role system messages use for the target model.
    pub system_message_mode: SystemMessageMode,
}

/// The converted input items and the warnings for parts the original skips.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Converted {
    pub input: Vec<Value>,
    pub warnings: Vec<String>,
}

/// Converts a prompt (AI SDK v5 message shape) into Responses input items.
pub fn convert_prompt(
    prompt: &[Value],
    options: ConversionOptions,
) -> Result<Converted, FactoryError> {
    let mut state = State::new(prompt, options);
    for message in prompt {
        match message["role"].as_str() {
            Some("user") => state.out.input.push(user_message(message)?),
            Some("system") => state.system_message(message)?,
            Some("assistant") => state.assistant_message(message)?,
            Some("tool") => state.tool_message(message)?,
            Some(role) => {
                return Err(FactoryError::new(format!(
                    "unsupported prompt role for responses continuation: {role}"
                )));
            }
            None => return Err(FactoryError::new("prompt message has no role")),
        }
    }
    Ok(state.out)
}

/// Appends converted items to the request's `input` array.
pub fn append_input(request: &mut WireRequest, items: Vec<Value>) -> Result<(), FactoryError> {
    let input = request
        .body
        .get_mut("input")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| FactoryError::new("responses request has no input array"))?;
    input.extend(items);
    Ok(())
}

/// Conversion state shared across the prompt.
struct State<'a> {
    options: ConversionOptions,
    /// Complete parallel groups by tool-call id; only collected with a previous response id.
    groups: HashMap<String, ParallelGroup<'a>>,
    emitted_calls: HashSet<String>,
    emitted_results: HashSet<String>,
    processed_approval_ids: HashSet<String>,
    out: Converted,
}

/// A complete parallel tool group: its shared metadata and results in index order.
struct ParallelGroup<'a> {
    meta: ParallelMeta,
    results: Vec<&'a Value>,
}

/// The `openai.parallelToolCall` metadata a call or result carries.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ParallelMeta {
    item_id: String,
    tool_call_id: String,
    tool_name: String,
    input: String,
    index: u64,
    count: u64,
}

impl ParallelMeta {
    fn from_part(part: &Value) -> Option<Self> {
        let meta = &part["providerOptions"]["openai"]["parallelToolCall"];
        let text = |key: &str| meta[key].as_str().map(str::to_owned);
        let index = meta["index"].as_u64()?;
        let count = meta["count"].as_u64()?;
        if count <= index {
            return None;
        }
        Some(Self {
            item_id: text("itemId")?,
            tool_call_id: text("toolCallId")?,
            tool_name: text("toolName")?,
            input: text("input")?,
            index,
            count,
        })
    }

    /// Same group, ignoring the member index.
    fn same_group(&self, other: &Self) -> bool {
        self.item_id == other.item_id
            && self.tool_call_id == other.tool_call_id
            && self.tool_name == other.tool_name
            && self.input == other.input
            && self.count == other.count
    }
}

impl<'a> State<'a> {
    fn system_message(&mut self, message: &Value) -> Result<(), FactoryError> {
        let content = message["content"]
            .as_str()
            .ok_or_else(|| FactoryError::new("system message has no string content"))?;
        if !message["providerOptions"]["openai"]["reasoningEffortUpdate"].is_null() {
            return Err(FactoryError::new(
                "message-level reasoningEffortUpdate is not supported for responses continuation",
            ));
        }
        let role = match self.options.system_message_mode {
            SystemMessageMode::System => "system",
            SystemMessageMode::Developer => "developer",
            SystemMessageMode::Remove => {
                self.out
                    .warnings
                    .push("system messages are removed for this model".to_owned());
                return Ok(());
            }
        };
        let content = match breakpoint(&message["providerOptions"]) {
            None => json!(content),
            Some(breakpoint) => json!([{
                "type": "input_text",
                "text": content,
                "prompt_cache_breakpoint": breakpoint,
            }]),
        };
        self.out
            .input
            .push(json!({ "role": role, "content": content }));
        Ok(())
    }

    fn new(prompt: &'a [Value], options: ConversionOptions) -> Self {
        let groups = if options.has_previous_response_id {
            complete_parallel_groups(prompt)
        } else {
            HashMap::new()
        };
        Self {
            options,
            groups,
            emitted_calls: HashSet::new(),
            emitted_results: HashSet::new(),
            processed_approval_ids: HashSet::new(),
            out: Converted::default(),
        }
    }

    fn assistant_message(&mut self, message: &Value) -> Result<(), FactoryError> {
        let mut has_preceding_reasoning = false;
        let mut referenced_reasoning = HashSet::new();
        for part in parts_of(message)? {
            match part["type"].as_str() {
                Some("text") => {
                    let openai = &part["providerOptions"]["openai"];
                    let item_id = openai["itemId"].as_str();
                    let can_reference = item_id.is_some()
                        && (!self.options.is_reasoning_model || has_preceding_reasoning);
                    if let (true, Some(id)) = (can_reference, item_id) {
                        self.out
                            .input
                            .push(json!({ "type": "item_reference", "id": id }));
                        continue;
                    }
                    let mut item = Map::new();
                    item.insert("role".to_owned(), json!("assistant"));
                    item.insert("content".to_owned(), part["text"].clone());
                    if let Some(phase) = openai.get("phase").filter(|phase| !phase.is_null()) {
                        item.insert("phase".to_owned(), phase.clone());
                    }
                    self.out.input.push(Value::Object(item));
                }
                Some("reasoning") => {
                    has_preceding_reasoning = true;
                    self.reasoning_part(part, &mut referenced_reasoning);
                }
                Some("tool-call") => self.tool_call(part)?,
                _ => return Err(unsupported_part("assistant", part)),
            }
        }
        Ok(())
    }

    fn reasoning_part(&mut self, part: &Value, referenced: &mut HashSet<String>) {
        let openai = &part["providerOptions"]["openai"];
        if let Some(id) = openai["itemId"].as_str() {
            if !self.options.has_previous_response_id && referenced.insert(id.to_owned()) {
                self.out
                    .input
                    .push(json!({ "type": "item_reference", "id": id }));
            }
            return;
        }
        match openai["reasoningEncryptedContent"].as_str() {
            Some(encrypted) => {
                let text = part["text"].as_str().unwrap_or_default();
                let summary = if text.is_empty() {
                    Vec::new()
                } else {
                    vec![json!({ "type": "summary_text", "text": text })]
                };
                self.out.input.push(json!({
                    "type": "reasoning",
                    "encrypted_content": encrypted,
                    "summary": summary,
                }));
            }
            None => self.out.warnings.push(format!(
                "Non-OpenAI reasoning parts are not supported. Skipping reasoning part: {part}."
            )),
        }
    }

    fn tool_call(&mut self, part: &Value) -> Result<(), FactoryError> {
        if let Some(group) = matching_group(&self.groups, part) {
            if self.emitted_calls.insert(group.meta.tool_call_id.clone()) {
                self.out.input.push(json!({
                    "type": "function_call",
                    "call_id": group.meta.tool_call_id,
                    "name": group.meta.tool_name,
                    "arguments": group.meta.input,
                }));
            }
            return Ok(());
        }
        if part["providerExecuted"].as_bool() == Some(true) {
            return Err(FactoryError::new(format!(
                "provider-executed tool call is not supported: {}",
                part["toolName"]
            )));
        }
        let openai = &part["providerOptions"]["openai"];
        let mut item = Map::new();
        item.insert("type".to_owned(), json!("function_call"));
        item.insert("call_id".to_owned(), part["toolCallId"].clone());
        item.insert("name".to_owned(), part["toolName"].clone());
        let arguments = part
            .get("input")
            .map_or_else(|| "{}".to_owned(), Value::to_string);
        item.insert("arguments".to_owned(), json!(arguments));
        for key in ["async", "namespace"] {
            if !openai[key].is_null() {
                item.insert(key.to_owned(), openai[key].clone());
            }
        }
        self.out.input.push(Value::Object(item));
        Ok(())
    }

    fn tool_message(&mut self, message: &Value) -> Result<(), FactoryError> {
        for part in parts_of(message)? {
            match part["type"].as_str() {
                Some("tool-approval-response") => {
                    self.approval_response(part)?;
                    continue;
                }
                Some("tool-result") => {}
                _ => return Err(unsupported_part("tool", part)),
            }
            if let Some(group) = matching_group(&self.groups, part) {
                if self.emitted_results.insert(group.meta.tool_call_id.clone()) {
                    let item = group_output(&group.results, &group.meta.tool_call_id)?;
                    self.out.input.push(item);
                }
                continue;
            }
            let output = &part["output"];
            let approval_id = &output["providerOptions"]["openai"]["approvalId"];
            if output["type"].as_str() == Some("execution-denied") && !approval_id.is_null() {
                continue;
            }
            let breakpoint = scalar_breakpoint(output, &part["providerOptions"]);
            self.out.input.push(json!({
                "type": "function_call_output",
                "call_id": part["toolCallId"],
                "output": function_output(output, breakpoint)?,
            }));
        }
        Ok(())
    }

    /// Emits an approval answer once per approval id across the whole prompt, as
    /// the shipped converter does. The server resolves the approval through an
    /// `item_reference` to the stored request, unless a previous response id already
    /// holds it.
    fn approval_response(&mut self, part: &Value) -> Result<(), FactoryError> {
        let approval_id = part["approvalId"]
            .as_str()
            .ok_or_else(|| FactoryError::new("tool approval response has no approvalId"))?;
        if !self.processed_approval_ids.insert(approval_id.to_owned()) {
            return Ok(());
        }
        let approved = part["approved"]
            .as_bool()
            .ok_or_else(|| FactoryError::new("tool approval response has no approved flag"))?;
        if !self.options.has_previous_response_id {
            self.out
                .input
                .push(json!({ "type": "item_reference", "id": approval_id }));
        }
        self.out.input.push(json!({
            "type": "mcp_approval_response",
            "approval_request_id": approval_id,
            "approve": approved,
        }));
        Ok(())
    }
}

/// The complete group a call or result belongs to, if its metadata matches it.
fn matching_group<'g, 'a>(
    groups: &'g HashMap<String, ParallelGroup<'a>>,
    part: &Value,
) -> Option<&'g ParallelGroup<'a>> {
    let meta = ParallelMeta::from_part(part)?;
    groups
        .get(&meta.tool_call_id)
        .filter(|group| meta.same_group(&group.meta))
}

/// Groups whose every member result is present and well-formed, keyed by tool-call id.
/// A duplicate index or a mismatched member marks the group invalid.
fn complete_parallel_groups(prompt: &[Value]) -> HashMap<String, ParallelGroup<'_>> {
    let mut pending: HashMap<String, (ParallelMeta, HashMap<u64, &Value>, bool)> = HashMap::new();
    for message in prompt.iter().filter(|m| m["role"].as_str() == Some("tool")) {
        let Some(parts) = message["content"].as_array() else {
            continue;
        };
        for part in parts
            .iter()
            .filter(|p| p["type"].as_str() == Some("tool-result"))
        {
            let Some(meta) = ParallelMeta::from_part(part) else {
                continue;
            };
            match pending.get_mut(&meta.tool_call_id) {
                None => {
                    let index = meta.index;
                    let id = meta.tool_call_id.clone();
                    pending.insert(id, (meta, HashMap::from([(index, part)]), false));
                }
                Some((first, results, invalid)) => {
                    if !first.same_group(&meta) || results.contains_key(&meta.index) {
                        *invalid = true;
                    } else {
                        results.insert(meta.index, part);
                    }
                }
            }
        }
    }
    pending
        .into_iter()
        .filter_map(|(id, (meta, mut results, invalid))| {
            if invalid || u64::try_from(results.len()).ok() != Some(meta.count) {
                return None;
            }
            let ordered = (0..meta.count)
                .map(|index| results.remove(&index))
                .collect::<Option<Vec<_>>>()?;
            Some((
                id,
                ParallelGroup {
                    meta,
                    results: ordered,
                },
            ))
        })
        .collect()
}

/// One `function_call_output` for a whole parallel group: each member's output
/// as the original serializes it, joined with newlines, or as per-member input
/// text items when any member carries a cache breakpoint.
fn group_output(results: &[&Value], call_id: &str) -> Result<Value, FactoryError> {
    let mut texts = Vec::with_capacity(results.len());
    let mut breakpoints = Vec::with_capacity(results.len());
    for result in results {
        let output = &result["output"];
        let breakpoint = scalar_breakpoint(output, &result["providerOptions"]).cloned();
        let raw = match output["type"].as_str() {
            Some("text" | "error-text") => output["value"]
                .as_str()
                .ok_or_else(|| FactoryError::new("text tool output has no string value"))?
                .to_owned(),
            Some("execution-denied") => output["reason"]
                .as_str()
                .unwrap_or("Tool call execution denied.")
                .to_owned(),
            Some("json" | "error-json") => output["value"].to_string(),
            Some("content") => content_parts(output)?.to_string(),
            other => {
                return Err(FactoryError::new(format!(
                    "unsupported tool output type for responses continuation: {}",
                    other.unwrap_or("untyped")
                )));
            }
        };
        texts.push(raw);
        breakpoints.push(breakpoint);
    }
    let output = if breakpoints.iter().any(Option::is_some) {
        Value::Array(
            texts
                .into_iter()
                .zip(breakpoints)
                .enumerate()
                .map(|(index, (text, breakpoint))| {
                    let text = if index == 0 {
                        text
                    } else {
                        format!("\n{text}")
                    };
                    let mut item = Map::new();
                    item.insert("type".to_owned(), json!("input_text"));
                    item.insert("text".to_owned(), json!(text));
                    insert_breakpoint(&mut item, breakpoint.as_ref());
                    Value::Object(item)
                })
                .collect(),
        )
    } else {
        json!(texts.join("\n"))
    };
    Ok(json!({
        "type": "function_call_output",
        "call_id": call_id,
        "output": output,
    }))
}

fn user_message(message: &Value) -> Result<Value, FactoryError> {
    let parts = parts_of(message)?
        .iter()
        .enumerate()
        .map(|(index, part)| match part["type"].as_str() {
            Some("text") => Ok(user_text(part)),
            Some("file") => user_file(part, index),
            _ => Err(unsupported_part("user", part)),
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(json!({ "role": "user", "content": parts }))
}

fn user_text(part: &Value) -> Value {
    let mut item = Map::new();
    item.insert("type".to_owned(), json!("input_text"));
    item.insert("text".to_owned(), part["text"].clone());
    insert_breakpoint(&mut item, breakpoint(&part["providerOptions"]));
    Value::Object(item)
}

/// A user `file` part as the shipped converter maps it for the openai provider:
/// images become `input_image` (with `imageDetail`), other files `input_file`.
/// Text file parts are rejected, and so are non-PDF files sent as inline bytes
/// because pass-through of unsupported files is off for Scarlett's model.
fn user_file(part: &Value, index: usize) -> Result<Value, FactoryError> {
    let media_type = part["mediaType"]
        .as_str()
        .ok_or_else(|| FactoryError::new("file part has no mediaType"))?;
    let data = &part["data"];
    let is_image = top_level_media_type(media_type) == "image";
    let mut item = Map::new();
    match data["type"].as_str() {
        Some("reference") => {
            let file_id = data["reference"]["openai"]
                .as_str()
                .ok_or_else(|| FactoryError::new("file reference has no openai id"))?;
            item.insert("file_id".to_owned(), json!(file_id));
        }
        Some("url") => {
            let url = data["url"]
                .as_str()
                .ok_or_else(|| FactoryError::new("file url part has no url"))?;
            let key = if is_image { "image_url" } else { "file_url" };
            item.insert(key.to_owned(), json!(url));
        }
        Some("data") => {
            let bytes = data["data"]
                .as_str()
                .ok_or_else(|| FactoryError::new("file data part is not a string"))?;
            if bytes.starts_with("file-") {
                item.insert("file_id".to_owned(), json!(bytes));
            } else {
                let full = full_media_type(media_type)?;
                let data_url = format!("data:{full};base64,{bytes}");
                if is_image {
                    item.insert("image_url".to_owned(), json!(data_url));
                } else {
                    if full != "application/pdf" {
                        return Err(FactoryError::new(format!(
                            "file part media type {full} is not supported for responses continuation"
                        )));
                    }
                    let filename = part["filename"]
                        .as_str()
                        .map_or_else(|| format!("part-{index}.pdf"), str::to_owned);
                    item.insert("filename".to_owned(), json!(filename));
                    item.insert("file_data".to_owned(), json!(data_url));
                }
            }
        }
        Some("text") => {
            return Err(FactoryError::new(
                "text file parts are not supported for responses continuation",
            ));
        }
        _ => return Err(unsupported_part("user file", data)),
    }
    let kind = if is_image {
        "input_image"
    } else {
        "input_file"
    };
    item.insert("type".to_owned(), json!(kind));
    if is_image {
        let detail = part["providerOptions"]["openai"]["imageDetail"].clone();
        if !detail.is_null() {
            item.insert("detail".to_owned(), detail);
        }
    }
    insert_breakpoint(&mut item, breakpoint(&part["providerOptions"]));
    Ok(Value::Object(item))
}

fn top_level_media_type(media_type: &str) -> &str {
    media_type.split('/').next().unwrap_or(media_type)
}

/// A media type with a concrete subtype. Detecting the subtype from inline bytes
/// (the shipped converter's `detectMediaType`) is not ported, so a partial type on
/// inline bytes is an explicit error rather than a guess.
fn full_media_type(media_type: &str) -> Result<&str, FactoryError> {
    let full = media_type
        .split_once('/')
        .is_some_and(|(_, subtype)| !subtype.is_empty() && subtype != "*");
    if full {
        Ok(media_type)
    } else {
        Err(FactoryError::new(format!(
            "file media type {media_type} needs a subtype; detecting it from inline bytes is not ported"
        )))
    }
}

fn parts_of(message: &Value) -> Result<&[Value], FactoryError> {
    message["content"]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| FactoryError::new("prompt message has no content array"))
}

fn unsupported_part(role: &str, part: &Value) -> FactoryError {
    FactoryError::new(format!(
        "unsupported {role} part for responses continuation: {}",
        part["type"].as_str().unwrap_or("untyped")
    ))
}

/// The `promptCacheBreakpoint` the part's `openai` options carry, if any.
fn breakpoint(provider_options: &Value) -> Option<&Value> {
    let breakpoint = &provider_options["openai"]["promptCacheBreakpoint"];
    (!breakpoint.is_null()).then_some(breakpoint)
}

fn insert_breakpoint(item: &mut Map<String, Value>, breakpoint: Option<&Value>) {
    if let Some(breakpoint) = breakpoint {
        item.insert("prompt_cache_breakpoint".to_owned(), breakpoint.clone());
    }
}

/// A scalar output's cache breakpoint: the output's own, else the result's.
/// Content outputs carry breakpoints per part instead.
fn scalar_breakpoint<'a>(output: &'a Value, result_options: &'a Value) -> Option<&'a Value> {
    if output["type"].as_str() == Some("content") {
        return None;
    }
    breakpoint(&output["providerOptions"]).or_else(|| breakpoint(result_options))
}

/// The `output` of a `function_call_output`: a string for scalar outputs (an
/// array with the breakpoint when one applies), or the content parts.
fn function_output(output: &Value, breakpoint: Option<&Value>) -> Result<Value, FactoryError> {
    let text = match output["type"].as_str() {
        Some("text" | "error-text") => output["value"]
            .as_str()
            .ok_or_else(|| FactoryError::new("text tool output has no string value"))?
            .to_owned(),
        Some("execution-denied") => output["reason"]
            .as_str()
            .unwrap_or("Tool call execution denied.")
            .to_owned(),
        Some("json" | "error-json") => output["value"].to_string(),
        Some("content") => return content_parts(output),
        other => {
            return Err(FactoryError::new(format!(
                "unsupported tool output type for responses continuation: {}",
                other.unwrap_or("untyped")
            )));
        }
    };
    Ok(match breakpoint {
        None => Value::String(text),
        Some(breakpoint) => json!([{
            "type": "input_text",
            "text": text,
            "prompt_cache_breakpoint": breakpoint,
        }]),
    })
}

fn content_parts(output: &Value) -> Result<Value, FactoryError> {
    let items = output["value"]
        .as_array()
        .ok_or_else(|| FactoryError::new("content tool output has no array value"))?;
    let parts = items
        .iter()
        .map(|item| {
            if item["type"].as_str() != Some("text") {
                return Err(FactoryError::new(format!(
                    "unsupported tool content part: {}",
                    item["type"].as_str().unwrap_or("untyped")
                )));
            }
            let mut part = Map::new();
            part.insert("type".to_owned(), json!("input_text"));
            part.insert("text".to_owned(), item["text"].clone());
            insert_breakpoint(&mut part, breakpoint(&item["providerOptions"]));
            Ok(Value::Object(part))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Value::Array(parts))
}

/// Sets the request's tools to `tools`, each built by [`function_tool`], with
/// `tool_choice` auto. An empty list removes both keys, as the original does.
pub fn set_tools(request: &mut WireRequest, tools: Vec<Value>) -> Result<(), FactoryError> {
    let body = request
        .body
        .as_object_mut()
        .ok_or_else(|| FactoryError::new("responses request body is not an object"))?;
    if tools.is_empty() {
        body.remove("tools");
        body.remove("tool_choice");
    } else {
        body.insert("tool_choice".to_owned(), json!("auto"));
        body.insert("tools".to_owned(), Value::Array(tools));
    }
    Ok(())
}

/// One Responses function tool, in the shape the original sends with
/// `strict: false`: the schema goes through as given.
pub fn function_tool(name: &str, description: &str, parameters: &Value) -> Value {
    let mut tool = Map::new();
    tool.insert("type".to_owned(), json!("function"));
    tool.insert("name".to_owned(), json!(name));
    tool.insert("description".to_owned(), json!(description));
    tool.insert("parameters".to_owned(), parameters.clone());
    tool.insert("strict".to_owned(), json!(false));
    Value::Object(tool)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each row of the shipped converter's vectors: the prompt in, the items and
    /// warnings out. Pinned to `mastra` 1.87.0's `convertToOpenAIResponsesInput`.
    #[test]
    fn prompt_conversion_matches_shipped_vectors() -> Result<(), FactoryError> {
        for line in include_str!("../tests/data/responses_continuation_vectors.jsonl").lines() {
            let row: Value =
                serde_json::from_str(line).map_err(|error| FactoryError::new(error.to_string()))?;
            let name = row["name"].as_str().unwrap_or_default();
            let system_message_mode = match row["options"]["systemMessageMode"].as_str() {
                Some("system") => SystemMessageMode::System,
                Some("developer") => SystemMessageMode::Developer,
                Some("remove") => SystemMessageMode::Remove,
                other => return Err(FactoryError::new(format!("{name}: system mode {other:?}"))),
            };
            let options = ConversionOptions {
                is_reasoning_model: row["options"]["isReasoningModel"].as_bool() == Some(true),
                has_previous_response_id: row["options"]["hasPreviousResponseId"].as_bool()
                    == Some(true),
                system_message_mode,
            };
            let prompt = row["prompt"]
                .as_array()
                .ok_or_else(|| FactoryError::new(format!("{name}: no prompt")))?;
            let converted = convert_prompt(prompt, options)?;
            assert_eq!(
                converted.input,
                row["input"].as_array().cloned().unwrap_or_default(),
                "{name}: input"
            );
            let warnings: Vec<String> = row["warnings"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|w| w.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            assert_eq!(converted.warnings, warnings, "{name}: warnings");
        }
        Ok(())
    }

    fn request() -> WireRequest {
        WireRequest {
            path: "/v1/responses".to_owned(),
            headers: Default::default(),
            body: json!({
                "model": "gpt-4o-mini",
                "input": [{ "role": "user", "content": [{ "type": "input_text", "text": "hi" }] }],
                "stream": true,
            }),
        }
    }

    #[test]
    fn tools_set_tool_choice_auto_and_empty_removes_both() -> Result<(), FactoryError> {
        let mut request = request();
        let tool = function_tool("task_check", "Check", &json!({ "type": "object" }));

        set_tools(&mut request, vec![tool.clone()])?;
        assert_eq!(request.body["tool_choice"], json!("auto"));
        assert_eq!(request.body["tools"], json!([tool]));

        set_tools(&mut request, Vec::new())?;
        assert!(request.body.get("tools").is_none());
        assert!(request.body.get("tool_choice").is_none());
        Ok(())
    }
}
