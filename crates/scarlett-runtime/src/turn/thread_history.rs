use std::sync::Arc;

use rig_core::completion::{
    AssistantContent, AssistantMessage, CompletionRequest, Message, ToolDefinition,
};
use rig_core::message::{CallId, ToolName};
use rig_memory::{Anchor, CompactionSettings, HeuristicTokenCounter, request_estimate};
use serde_json::{Map, Value, json};

use crate::turn::FactoryError;

/// Maximum serialized wire size for a single tool result sent to the model.
/// Stored rows retain the full untruncated payload; wire projection bounds it
/// with head+tail truncation while preserving valid JSON.
pub const WIRE_TOOL_RESULT_MAX_BYTES: usize = 48 * 1024;

pub trait ThreadHistory {
    fn stored_rows(&self) -> Result<Vec<Value>, FactoryError>;
    fn prompt_messages(&self) -> Result<Vec<Value>, FactoryError> {
        chat_history(&self.stored_rows()?)
    }
    fn take_pending_user_messages(&self) -> Result<Vec<(String, Value)>, FactoryError> {
        Ok(Vec::new())
    }
    fn finish_with_pending_user_messages(
        &self,
    ) -> Result<Option<Vec<(String, Value)>>, FactoryError> {
        let messages = self.take_pending_user_messages()?;
        Ok((!messages.is_empty()).then_some(messages))
    }
}

const DEFAULT_DENIAL: &str = "Tool call was not approved by the user";

// Count serialized bytes without allocating a second request buffer.
pub(crate) fn serialized_size<T: serde::Serialize>(value: &T) -> Result<usize, FactoryError> {
    struct Bytes(usize);
    impl std::io::Write for Bytes {
        fn write(&mut self, part: &[u8]) -> std::io::Result<usize> {
            self.0 = self
                .0
                .checked_add(part.len())
                .ok_or_else(|| std::io::Error::other("serialized size overflow"))?;
            Ok(part.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut bytes = Bytes(0);
    serde_json::to_writer(&mut bytes, value).map_err(|e| FactoryError::new(e.to_string()))?;
    Ok(bytes.0)
}

/// Truncate `text` to at most `max_bytes` UTF-8 bytes by keeping both a head
/// and a tail separated by an explicit truncation marker. Biased toward the
/// tail (2/3) so compiler errors, stack traces, and test summaries survive.
#[must_use]
pub fn truncate_head_tail(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let worst_marker = format!("\n... [truncated {} bytes] ...\n", text.len());
    if max_bytes <= worst_marker.len() {
        return text[..text.floor_char_boundary(max_bytes)].to_owned();
    }
    let content_budget = max_bytes - worst_marker.len();
    let head_budget = content_budget / 3;
    let tail_budget = content_budget - head_budget;
    let head_end = text.floor_char_boundary(head_budget);
    let tail_start = text.ceil_char_boundary(text.len().saturating_sub(tail_budget));
    if head_end >= tail_start {
        return text.to_owned();
    }
    let omitted = tail_start - head_end;
    let marker = format!("\n... [truncated {omitted} bytes] ...\n");
    let mut out = String::with_capacity(head_end + marker.len() + (text.len() - tail_start));
    out.push_str(&text[..head_end]);
    out.push_str(&marker);
    out.push_str(&text[tail_start..]);
    out
}

/// Truncate `text` so that its JSON-encoded string representation (including
/// surrounding quotes and escapes) fits within `max_json_bytes`.
fn truncate_string_for_json_budget(text: &str, max_json_bytes: usize) -> String {
    if max_json_bytes < 2 {
        return String::new();
    }
    let orig_json_len = serialized_size(&Value::String(text.to_owned())).unwrap_or(usize::MAX);
    if orig_json_len <= max_json_bytes {
        return text.to_owned();
    }
    let mut raw_limit = max_json_bytes.saturating_sub(2).min(text.len());
    loop {
        let candidate = truncate_head_tail(text, raw_limit);
        let actual = serialized_size(&Value::String(candidate.clone())).unwrap_or(usize::MAX);
        if actual <= max_json_bytes || raw_limit == 0 {
            return if actual <= max_json_bytes {
                candidate
            } else {
                String::new()
            };
        }
        let scaled = raw_limit.saturating_mul(max_json_bytes) / actual;
        raw_limit = scaled.min(raw_limit.saturating_sub(1));
    }
}

/// Bound an oversized tool result for wire transmission to at most `max_bytes`
/// while preserving valid JSON and head+tail context (especially `stdout` and
/// `stderr` fields in structured JSON objects like cargo tool outputs).
#[must_use]
pub fn truncate_wire_tool_result(result: &Value, max_bytes: usize) -> String {
    if serialized_size(result).is_ok_and(|len| len <= max_bytes) {
        return result.to_string();
    }
    match result {
        Value::String(text) => {
            Value::String(truncate_string_for_json_budget(text, max_bytes)).to_string()
        }
        Value::Object(map) => {
            if let Some(bounded) = truncate_object_string_fields(map, max_bytes) {
                return bounded;
            }
            truncation_envelope(&result.to_string(), max_bytes)
        }
        _ => truncation_envelope(&result.to_string(), max_bytes),
    }
}

fn truncate_object_string_fields(map: &Map<String, Value>, max_bytes: usize) -> Option<String> {
    let mut string_fields: Vec<(&str, &str, usize)> = Vec::new();
    let mut skeleton = Map::with_capacity(map.len());
    for (key, value) in map {
        if let Value::String(text) = value {
            let json_len = serialized_size(value).ok()?;
            string_fields.push((key.as_str(), text.as_str(), json_len));
            skeleton.insert(key.clone(), Value::String(String::new()));
        } else {
            skeleton.insert(key.clone(), value.clone());
        }
    }
    if string_fields.is_empty() {
        return None;
    }
    let skeleton_bytes = serialized_size(&Value::Object(skeleton)).ok()?;
    if skeleton_bytes > max_bytes {
        return None;
    }
    // Each placeholder `""` in `skeleton` contributed 2 bytes.
    let mut remaining_budget = max_bytes
        .saturating_sub(skeleton_bytes)
        .checked_add(string_fields.len().saturating_mul(2))?;

    // Water-filling: keep small string fields intact and allocate the remaining
    // budget fairly across oversized string fields (e.g., `stdout`, `stderr`).
    string_fields.sort_by_key(|&(_, _, json_len)| json_len);
    let mut truncated_values: std::collections::HashMap<&str, String> =
        std::collections::HashMap::with_capacity(string_fields.len());
    let total_fields = string_fields.len();
    for (idx, (key, text, orig_json_len)) in string_fields.into_iter().enumerate() {
        let fields_left = total_fields - idx;
        let fair_share = remaining_budget / fields_left;
        if orig_json_len <= fair_share {
            remaining_budget = remaining_budget.saturating_sub(orig_json_len);
            truncated_values.insert(key, text.to_owned());
        } else {
            let bounded = truncate_string_for_json_budget(text, fair_share);
            let actual_json_len =
                serialized_size(&Value::String(bounded.clone())).unwrap_or(fair_share);
            remaining_budget = remaining_budget.saturating_sub(actual_json_len);
            truncated_values.insert(key, bounded);
        }
    }

    let mut out_map = Map::with_capacity(map.len());
    for (key, value) in map {
        if let Some(bounded) = truncated_values.remove(key.as_str()) {
            out_map.insert(key.clone(), Value::String(bounded));
        } else {
            out_map.insert(key.clone(), value.clone());
        }
    }
    let serialized = Value::Object(out_map).to_string();
    (serialized.len() <= max_bytes).then_some(serialized)
}

fn truncation_envelope(raw: &str, max_bytes: usize) -> String {
    let original_bytes = raw.len();
    let empty_envelope = json!({
        "truncated": true,
        "original_bytes": original_bytes,
        "preview": "",
    })
    .to_string();
    if empty_envelope.len() > max_bytes {
        return empty_envelope;
    }
    let preview_budget = max_bytes - empty_envelope.len() + 2;
    let preview = truncate_string_for_json_budget(raw, preview_budget);
    json!({
        "truncated": true,
        "original_bytes": original_bytes,
        "preview": preview,
    })
    .to_string()
}

/// Deterministic forward-chunked hysteresis window selection over exchange costs.
///
/// Processes exchanges strictly forward from index `0` to `costs.len() - 1`.
/// When adding exchange `i` exceeds `budget_bytes`, drops leading exchanges in
/// chunks of at least `budget_bytes / 2` bytes (minimum 1 exchange) until the
/// remaining window fits, never dropping exchange `i` during chunk eviction.
/// If exchange `i` alone exceeds `budget_bytes`, advances past it (`None` when
/// `i` is the final exchange).
pub(crate) fn select_stable_window_start(
    costs: &[usize],
    budget_bytes: usize,
    array_overhead: usize,
) -> Result<Option<usize>, FactoryError> {
    if costs.is_empty() {
        return Ok(None);
    }
    let chunk_target = budget_bytes / 2;
    let mut start = 0usize;
    let mut window_cost = 0usize;

    for (i, &cost) in costs.iter().enumerate() {
        window_cost = window_cost
            .checked_add(cost)
            .ok_or_else(|| FactoryError::new("serialized chat size overflow"))?;

        loop {
            let total = array_overhead
                .checked_add(window_cost)
                .ok_or_else(|| FactoryError::new("serialized chat size overflow"))?;
            if total <= budget_bytes {
                break;
            }
            if start == i {
                if i + 1 == costs.len() {
                    return Ok(None);
                }
                start = i + 1;
                window_cost = 0;
                break;
            }
            let mut dropped = 0usize;
            while start < i {
                let evict = costs[start];
                window_cost = window_cost.saturating_sub(evict);
                dropped = dropped.saturating_add(evict);
                start += 1;
                let fits = array_overhead
                    .checked_add(window_cost)
                    .is_some_and(|total| total <= budget_bytes);
                if dropped >= chunk_target && fits {
                    break;
                }
            }
        }
    }

    Ok((start < costs.len()).then_some(start))
}

/// Project SQL-ordered rows starting at the first user/signal row without
/// applying byte-budget truncation.
pub(crate) fn rows_to_chat(rows: &[Value]) -> Result<Vec<Value>, FactoryError> {
    let Some(first_user) = rows
        .iter()
        .position(|row| row["role"] == "user" || row["role"] == "signal")
    else {
        return Ok(Vec::new());
    };
    let mut chat = Vec::new();
    for row in &rows[first_user..] {
        chat.extend(row_messages(row)?);
    }
    Ok(chat)
}

/// SQL rows already have a stable time/id order. Drop only whole older exchanges
/// using deterministic forward-chunked hysteresis so the leading anchor stays
/// stable across consecutive turns for provider prefix caching.
pub fn recent_chat_stable(rows: &[Value], bytes: usize) -> Result<Vec<Value>, FactoryError> {
    let Some(first_user) = rows
        .iter()
        .position(|row| row["role"] == "user" || row["role"] == "signal")
    else {
        return Ok(Vec::new());
    };
    let mut exchange_starts: Vec<usize> = Vec::new();
    let mut exchange_costs: Vec<usize> = Vec::new();
    for (idx, row) in rows.iter().enumerate().skip(first_user) {
        let size = serialized_size(row)?;
        if row["role"] == "user" || row["role"] == "signal" {
            exchange_starts.push(idx);
            exchange_costs.push(size);
        } else if let Some(last) = exchange_costs.last_mut() {
            *last = last
                .checked_add(size)
                .ok_or_else(|| FactoryError::new("serialized size overflow"))?;
        }
    }
    let Some(start_exchange) = select_stable_window_start(&exchange_costs, bytes, 0)? else {
        return Ok(Vec::new());
    };
    let start_row = exchange_starts[start_exchange];
    let mut chat = Vec::new();
    for row in &rows[start_row..] {
        chat.extend(row_messages(row)?);
    }
    Ok(chat)
}

/// SQL rows already have a stable time/id order. Drop only whole older exchanges.
pub fn recent_chat(rows: &[Value], bytes: usize) -> Result<Vec<Value>, FactoryError> {
    recent_chat_stable(rows, bytes)
}

pub fn chat_history(rows: &[Value]) -> Result<Vec<Value>, FactoryError> {
    let mut keyed = rows
        .iter()
        .map(|row| Ok((created_at(row)?, row)))
        .collect::<Result<Vec<_>, FactoryError>>()?;
    keyed.sort_by(|a, b| a.0.cmp(b.0));
    let mut chat = Vec::new();
    for (_, row) in keyed {
        chat.extend(row_messages(row)?);
    }
    Ok(chat)
}

fn created_at(row: &Value) -> Result<&str, FactoryError> {
    row["createdAt"]
        .as_str()
        .ok_or_else(|| FactoryError::new("stored row has no createdAt"))
}

fn row_messages(row: &Value) -> Result<Vec<Value>, FactoryError> {
    let parts = &row["content"]["parts"];
    match (row["role"].as_str(), row["type"].as_str()) {
        (Some("signal"), Some("user")) | (Some("user"), Some("text")) => {
            Ok(vec![json!({"role": "user", "content": user_text(parts)?})])
        }
        (Some("assistant"), _) => assistant_messages(parts),
        (role, kind) => Err(FactoryError::new(format!(
            "unported stored row role and type: {role:?}, {kind:?}"
        ))),
    }
}

#[derive(Default)]
struct Step {
    text: String,
    calls: Vec<Value>,
    results: Vec<Value>,
}

impl Step {
    fn push_call(&mut self, invocation: &Value) -> Result<(), FactoryError> {
        let id = str_field(invocation, "toolCallId")?;
        let name = str_field(invocation, "toolName")?;
        let content = match invocation["state"].as_str() {
            Some("result") => {
                truncate_wire_tool_result(&invocation["result"], WIRE_TOOL_RESULT_MAX_BYTES)
            }
            Some("output-denied") => truncate_head_tail(
                invocation["approval"]["reason"]
                    .as_str()
                    .unwrap_or(DEFAULT_DENIAL),
                WIRE_TOOL_RESULT_MAX_BYTES,
            ),
            other => {
                return Err(FactoryError::new(format!("unported tool state: {other:?}")));
            }
        };
        self.calls.push(json!({
            "id": id,
            "type": "function",
            "function": {"name": name, "arguments": invocation["args"].to_string()},
        }));
        self.results.push(json!({
            "role": "tool",
            "tool_call_id": id,
            "content": content,
        }));
        Ok(())
    }

    fn flush(&mut self, messages: &mut Vec<Value>) {
        if self.text.is_empty() && self.calls.is_empty() {
            return;
        }
        let content = if self.text.is_empty() && !self.calls.is_empty() {
            Value::Null
        } else {
            Value::String(std::mem::take(&mut self.text))
        };
        let mut message = json!({"role": "assistant", "content": content});
        if !self.calls.is_empty() {
            message["tool_calls"] = Value::Array(std::mem::take(&mut self.calls));
        }
        messages.push(message);
        messages.append(&mut self.results);
    }
}

fn assistant_messages(parts: &Value) -> Result<Vec<Value>, FactoryError> {
    let mut messages = Vec::new();
    let mut step = Step::default();
    for part in part_list(parts)? {
        match part["type"].as_str() {
            Some("text") => step.text.push_str(str_field(part, "text")?),
            Some("step-start") => step.flush(&mut messages),
            Some("tool-invocation") => step.push_call(&part["toolInvocation"])?,
            Some("error") => {}
            other => {
                return Err(FactoryError::new(format!(
                    "unported stored part: {other:?}"
                )));
            }
        }
    }
    step.flush(&mut messages);
    Ok(messages)
}

fn user_text(parts: &Value) -> Result<String, FactoryError> {
    let mut text = String::new();
    for part in part_list(parts)? {
        match part["type"].as_str() {
            Some("text") => text.push_str(str_field(part, "text")?),
            Some("step-start") => {}
            other => {
                return Err(FactoryError::new(format!(
                    "unported stored part: {other:?}"
                )));
            }
        }
    }
    Ok(text)
}

fn part_list(parts: &Value) -> Result<&[Value], FactoryError> {
    parts
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| FactoryError::new("stored row has no parts array"))
}

fn str_field<'a>(value: &'a Value, key: &str) -> Result<&'a str, FactoryError> {
    value[key]
        .as_str()
        .ok_or_else(|| FactoryError::new(format!("stored part has no string {key}")))
}

/// Summary of estimated prompt context pressure computed via `rig_memory`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContextBudgetReport {
    pub estimated_tokens: u64,
    pub context_window: u64,
    pub should_compact: bool,
    pub anchored_input_tokens: Option<u64>,
}

fn fallback_tool_name(name: Option<&str>) -> Option<ToolName> {
    ToolName::new(name.filter(|raw| !raw.is_empty()).unwrap_or("tool")).ok()
}

/// Convert an OpenAI-format wire message `Value` into a `rig_core` `Message`
/// for token estimation and compaction budgeting with `rig_memory`.
#[must_use]
pub fn wire_message_to_rig(message: &Value) -> Message {
    let role = message.get("role").and_then(Value::as_str);
    let content_text = || {
        message
            .get("content")
            .map(|value| match value {
                Value::String(text) => text.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            })
            .unwrap_or_default()
    };
    match role {
        Some("system") => Message::system(content_text()),
        Some("user") => Message::user(content_text()),
        Some("tool") => {
            let call_id = message
                .get("tool_call_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let Some(tool_name) = fallback_tool_name(message.get("name").and_then(Value::as_str)) else {
                return Message::user(content_text());
            };
            Message::tool_result(CallId::from_wire(call_id), tool_name, content_text())
        }
        Some("assistant") => {
            let mut parts = Vec::new();
            let text = content_text();
            if !text.is_empty() {
                parts.push(AssistantContent::text(text));
            }
            if let Some(calls) = message.get("tool_calls").and_then(Value::as_array) {
                for call in calls {
                    let id = call
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let func = call.get("function");
                    let Some(name) = fallback_tool_name(
                        func.and_then(|f| f.get("name")).and_then(Value::as_str),
                    ) else {
                        continue;
                    };
                    let arguments =
                        func.and_then(|f| f.get("arguments"))
                            .map(|raw| match raw {
                                Value::String(text) => serde_json::from_str::<Value>(text)
                                    .unwrap_or_else(|_| raw.clone()),
                                other => other.clone(),
                            })
                            .unwrap_or_else(|| json!({}));
                    parts.push(AssistantContent::tool_call(id, name, arguments));
                }
            }
            Message::Assistant(AssistantMessage::new(parts))
        }
        _ => Message::user(message.to_string()),
    }
}

/// Convert an OpenAI-format wire tool schema `Value` into a `rig_core` `ToolDefinition`.
#[must_use]
pub fn wire_tool_to_rig(tool: &Value) -> Option<ToolDefinition> {
    let function = tool.get("function").unwrap_or(tool);
    let name = ToolName::new(function.get("name")?.as_str()?).ok()?;
    let description = function
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let parameters = function
        .get("parameters")
        .cloned()
        .unwrap_or_else(|| json!({}));
    Some(ToolDefinition::new(name, description, parameters))
}

/// Estimate total input tokens for wire messages and tool schemas using
/// `rig_memory::HeuristicTokenCounter` and `rig_memory::request_estimate`.
#[must_use]
pub fn estimate_wire_chat_tokens(messages: &[Value], tools: &[Value]) -> u64 {
    let rig_tools: Vec<Arc<ToolDefinition>> = tools
        .iter()
        .filter_map(wire_tool_to_rig)
        .map(Arc::new)
        .collect();
    if messages.is_empty() {
        let counter = HeuristicTokenCounter::default();
        return rig_tools
            .iter()
            .map(|tool| counter.count_tool(tool))
            .fold(0usize, usize::saturating_add) as u64;
    }
    let rig_messages: Vec<Arc<Message>> = messages
        .iter()
        .map(wire_message_to_rig)
        .map(Arc::new)
        .collect();
    let mut request = CompletionRequest::new((*rig_messages[0]).clone());
    request.chat_history = rig_messages;
    request.tools = rig_tools;
    request_estimate(&request)
}

/// Evaluate context token usage and compaction pressure using `rig_memory`'s
/// `HeuristicTokenCounter`, `request_estimate`, `CompactionSettings`, and
/// optional provider-reported `Anchor`.
#[must_use]
pub fn evaluate_context_budget(
    messages: &[Value],
    tools: &[Value],
    context_window: u64,
    settings: CompactionSettings,
    anchor: Option<Anchor>,
) -> ContextBudgetReport {
    let (estimated_tokens, anchored_input_tokens) = match anchor {
        Some(anchor)
            if anchor.usage.input_tokens.is_some()
                && usize::try_from(anchor.through.get())
                    .is_ok_and(|through| through <= messages.len()) =>
        {
            let reported = anchor.usage.input_tokens.unwrap_or(0);
            let through = usize::try_from(anchor.through.get()).unwrap_or(messages.len());
            let counter = HeuristicTokenCounter::default();
            let trailing_tokens = messages[through..]
                .iter()
                .map(|msg| counter.count(&wire_message_to_rig(msg)) as u64)
                .fold(0u64, u64::saturating_add);
            (reported.saturating_add(trailing_tokens), Some(reported))
        }
        _ => (estimate_wire_chat_tokens(messages, tools), None),
    };
    let should_compact = settings.should_compact(estimated_tokens, context_window);
    ContextBudgetReport {
        estimated_tokens,
        context_window,
        should_compact,
        anchored_input_tokens,
    }
}
