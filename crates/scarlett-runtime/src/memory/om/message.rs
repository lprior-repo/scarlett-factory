use std::borrow::{Borrow, Cow};
use std::collections::HashSet;

use serde_json::{Map, Number, Value};

use super::error::OmError;
use super::record::ObservationalMemoryRecord;
use super::thresholds::js_round;
use super::tokens::estimate_token_count;

const TOKENS_PER_MESSAGE: f64 = 3.8;
const TOKENS_PER_CONVERSATION: i64 = 24;
const TOOL_EXECUTION_FAILED: &str = "Tool execution failed";
const TOOL_CALL_NOT_APPROVED: &str = "Tool call was not approved by the user";
const EMPTY_TOOL_RESULT: &str = "[empty result]";
const ENCRYPTED_CONTENT_KEY: &str = "encryptedContent";
const ENCRYPTED_CONTENT_REDACTION_THRESHOLD: usize = 256;
const ATTACHMENT_CONTENT_PART_TYPES: [&str; 5] =
    ["image", "image-data", "media", "audio", "file-data"];

static NULL: Value = Value::Null;

#[derive(Clone, Debug, PartialEq)]
pub struct OmMessage {
    pub id: String,
    pub role: String,
    pub message_type: Option<String>,
    pub created_at_ms: Option<i64>,
    pub content: Value,
}

#[derive(Default)]
struct PartCount {
    tokens: u64,
    overhead_delta: i32,
    extra_messages: f64,
}

impl PartCount {
    fn plain(tokens: u64) -> Self {
        Self {
            tokens,
            ..Self::default()
        }
    }
}

pub fn count_message(message: &OmMessage) -> Result<i64, OmError> {
    let mut payload = estimate_text(&message.role);
    let mut overhead = TOKENS_PER_MESSAGE;
    let mut extra_messages: f64 = 0.0;
    match &message.content {
        Value::String(_) => {
            payload += count_js_string(&message.content, "message.content")?;
        }
        Value::Object(content) => {
            if let Some(parts) = content.get("parts").and_then(Value::as_array) {
                for part in parts {
                    let count = count_part(part)?;
                    payload += count.tokens;
                    overhead += f64::from(count.overhead_delta);
                    extra_messages += count.extra_messages;
                }
            } else if let Some(text) = content.get("content") {
                payload += count_js_string(text, "message.content.content")?;
            }
        }
        _ => {}
    }
    if extra_messages > 0.0 {
        overhead += extra_messages * TOKENS_PER_MESSAGE;
    }
    let total = js_round(payload as f64 + overhead);
    Ok(match i64::try_from(total) {
        Ok(value) => value,
        Err(_) if total.is_nan() => 0,
        Err(_) if total.is_sign_negative() => i64::MIN,
        Err(_) => i64::MAX,
    })
}

pub fn count_messages<M: Borrow<OmMessage>>(messages: &[M]) -> Result<i64, OmError> {
    if messages.is_empty() {
        return Ok(0);
    }
    let mut total = TOKENS_PER_CONVERSATION;
    for message in messages {
        total += count_message(message.borrow())?;
    }
    Ok(total)
}

fn count_js_string(value: &Value, field: &'static str) -> Result<u64, OmError> {
    match value {
        Value::Null | Value::Bool(false) => Ok(0),
        Value::Number(number) if number.as_f64() == Some(0.0) => Ok(0),
        Value::String(text) => Ok(estimate_text(text)),
        _ => Err(OmError::UnsupportedValue(field)),
    }
}

fn estimate_text(text: &str) -> u64 {
    if text.is_empty() {
        0
    } else {
        estimate_token_count(text)
    }
}

fn count_part(part: &Value) -> Result<PartCount, OmError> {
    let kind = part_type(part);
    if let Some(kind @ ("image" | "file")) = kind {
        return Err(OmError::UnsupportedPart(kind.to_owned()));
    }
    if kind == Some("text") {
        let text = match part.get("text") {
            Some(text) => text,
            None => &NULL,
        };
        return Ok(PartCount::plain(count_js_string(
            text,
            "message.content.parts[].text",
        )?));
    }
    if kind == Some("tool-invocation")
        && let Some(count) = count_tool_invocation(part)?
    {
        return Ok(count);
    }
    match kind {
        Some("step-start" | "reasoning") => Ok(PartCount::default()),
        Some(kind) if kind.starts_with("data-") => Ok(PartCount::default()),
        _ => Ok(PartCount::plain(estimate_text(
            &serialize_part_for_counting(part),
        ))),
    }
}

fn count_tool_invocation(part: &Value) -> Result<Option<PartCount>, OmError> {
    let invocation = part
        .get("toolInvocation")
        .filter(|value| value.is_object())
        .ok_or(OmError::InvalidField("toolInvocation"))?;
    let count = match invocation.get("state").and_then(Value::as_str) {
        Some("call" | "partial-call" | "approval-requested") => {
            count_tool_call_signature(invocation)?
        }
        Some("approval-responded") => {
            let mut count = count_tool_call_signature(invocation)?;
            count.extra_messages = 1.0;
            count.tokens += count_js_string(
                approval_reason(invocation),
                "toolInvocation.approval.reason",
            )?;
            count
        }
        Some("result" | "output-denied" | "output-error") => {
            let mut count = count_tool_call_signature(invocation)?;
            count.extra_messages = 1.0;
            match tool_outcome(part)? {
                ToolOutcome::Result { value, .. } => {
                    count.tokens += estimate_text(&stringify_tool_result(value));
                    if !value.is_string() {
                        count.overhead_delta -= 12;
                    }
                }
                ToolOutcome::Error(text) => count.tokens += estimate_text(&text),
                ToolOutcome::Denied(text) | ToolOutcome::Empty(text) => {
                    count.tokens += estimate_text(text)
                }
            }
            count
        }
        _ => return Ok(None),
    };
    Ok(Some(count))
}

fn count_tool_call_signature(invocation: &Value) -> Result<PartCount, OmError> {
    let tool_name = match invocation.get("toolName") {
        Some(name) => name,
        None => &NULL,
    };
    let mut count = PartCount::plain(count_js_string(tool_name, "toolInvocation.toolName")?);
    if let Some(args) = invocation.get("args") {
        match args {
            Value::String(_) => {
                count.tokens += count_js_string(args, "toolInvocation.args")?;
            }
            _ => {
                count.tokens += estimate_text(&compact_json(args));
                count.overhead_delta -= 12;
            }
        }
    }
    Ok(count)
}

pub enum ToolOutcome<'a> {
    Result { value: &'a Value, is_error: bool },
    Error(String),
    Denied(&'a str),
    Empty(&'static str),
}

pub fn tool_outcome(part: &Value) -> Result<ToolOutcome<'_>, OmError> {
    let invocation = match part.get("toolInvocation") {
        Some(invocation) => invocation,
        None => &NULL,
    };
    let state = invocation.get("state").and_then(Value::as_str);
    match state {
        Some("output-denied") => {
            return Ok(ToolOutcome::Denied(match approval_reason(invocation) {
                Value::String(text) if !is_blank(text) => text,
                Value::Null | Value::String(_) => TOOL_CALL_NOT_APPROVED,
                _ => return Err(OmError::InvalidField("toolInvocation.approval.reason")),
            }));
        }
        Some("result") => {
            let is_error = invocation.get("isError").and_then(Value::as_bool) == Some(true);
            if let Some(value) = part
                .pointer("/providerMetadata/scarlett/modelOutput")
                .filter(|value| !value.is_null())
                .or_else(|| invocation.get("result"))
                .filter(|result| result.as_str().is_none_or(|text| !is_blank(text)))
            {
                if has_attachment_content(value) {
                    return Err(OmError::UnsupportedPart(
                        "tool-result attachment content".to_owned(),
                    ));
                }
                return Ok(ToolOutcome::Result { value, is_error });
            }
            if !is_error {
                return Ok(ToolOutcome::Empty(EMPTY_TOOL_RESULT));
            }
        }
        Some("output-error") => {}
        _ => return Err(OmError::InvalidField("toolInvocation.state")),
    }
    let error = tool_error_text_to_string(invocation.get("errorText"));
    Ok(ToolOutcome::Error(if is_blank(&error) {
        TOOL_EXECUTION_FAILED.to_owned()
    } else {
        error
    }))
}

fn approval_reason(invocation: &Value) -> &Value {
    match invocation
        .get("approval")
        .and_then(|approval| approval.get("reason"))
    {
        Some(reason) => reason,
        None => &NULL,
    }
}

pub fn tool_error_text_to_string(error_text: Option<&Value>) -> String {
    match error_text {
        None | Some(Value::Null) => String::new(),
        Some(other) => stringify_tool_result(other),
    }
}

fn has_attachment_content(result: &Value) -> bool {
    let Some(output) = result.as_object() else {
        return false;
    };
    let content = match (
        output.get("type").and_then(Value::as_str),
        output.get("value"),
    ) {
        (Some("content"), Some(Value::Array(items))) => items,
        _ => match output.get("content") {
            Some(Value::Array(items)) => items,
            _ => return false,
        },
    };
    content.iter().any(|item| {
        item.get("type")
            .and_then(Value::as_str)
            .is_some_and(|kind| ATTACHMENT_CONTENT_PART_TYPES.contains(&kind))
            && item.get("data").is_some_and(Value::is_string)
    })
}

fn serialize_part_for_counting(part: &Value) -> String {
    let Value::Object(fields) = part else {
        return compact_json(part);
    };
    let has_estimate = part
        .pointer("/providerMetadata/scarlett/tokenEstimate")
        .and_then(Value::as_f64)
        .is_some_and(|estimate| estimate != 0.0);
    if !has_estimate {
        return compact_json(part);
    }
    let mut out = String::from("{");
    let mut first = true;
    for (key, value) in fields {
        if key == "providerMetadata" {
            if let Some(stripped) = strip_token_estimate(value) {
                push_member(&mut out, &mut first, key, &stripped);
            }
        } else {
            push_member(&mut out, &mut first, key, value);
        }
    }
    out.push('}');
    out
}

fn strip_token_estimate(provider: &Value) -> Option<Value> {
    let mut provider: Map<String, Value> = provider.as_object()?.clone();
    if let Some(Value::Object(scarlett)) = provider.get_mut("scarlett") {
        scarlett.shift_remove("tokenEstimate");
        if scarlett.is_empty() {
            provider.shift_remove("scarlett");
        }
    }
    (!provider.is_empty()).then_some(Value::Object(provider))
}

fn push_member(out: &mut String, first: &mut bool, key: &str, value: &Value) {
    if !*first {
        out.push(',');
    }
    *first = false;
    write_js_string(key, out);
    out.push(':');
    write_json(value, None, false, 0, out);
}

fn compact_json(value: &Value) -> String {
    let mut out = String::new();
    write_json(value, None, false, 0, &mut out);
    out
}

pub fn stringify_tool_result(value: &Value) -> String {
    if let Value::String(text) = value {
        return text.clone();
    }
    let mut out = String::new();
    write_json(value, Some(2), true, 0, &mut out);
    out
}

fn write_json(value: &Value, indent: Option<usize>, redact: bool, depth: usize, out: &mut String) {
    enum Task<'a> {
        Visit(&'a Value, usize),
        Member(usize, usize, Option<&'a str>, &'a Value),
        Close(usize, char),
    }
    let mut stack = vec![Task::Visit(value, depth)];
    while let Some(task) = stack.pop() {
        match task {
            Task::Close(level, c) => {
                write_newline(indent, level, out);
                out.push(c);
            }
            Task::Member(index, level, key, item) => {
                if index > 0 {
                    out.push(',');
                }
                write_newline(indent, level, out);
                if let Some(key) = key {
                    write_js_string(key, out);
                    out.push(':');
                    if indent.is_some() {
                        out.push(' ');
                    }
                    if let Some(marker) = redacted_encrypted_content(redact, key, item) {
                        write_js_string(&marker, out);
                        continue;
                    }
                }
                stack.push(Task::Visit(item, level));
            }
            Task::Visit(value, level) => match value {
                Value::Null => out.push_str("null"),
                Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
                Value::Number(number) => write_js_number(number, out),
                Value::String(text) => write_js_string(text, out),
                Value::Array(items) if items.is_empty() => out.push_str("[]"),
                Value::Object(fields) if fields.is_empty() => out.push_str("{}"),
                Value::Array(items) => {
                    out.push('[');
                    stack.push(Task::Close(level, ']'));
                    for (index, item) in items.iter().enumerate().rev() {
                        stack.push(Task::Member(index, level + 1, None, item));
                    }
                }
                Value::Object(fields) => {
                    out.push('{');
                    stack.push(Task::Close(level, '}'));
                    for (index, (key, item)) in fields.iter().enumerate().rev() {
                        stack.push(Task::Member(index, level + 1, Some(key), item));
                    }
                }
            },
        }
    }
}

fn redacted_encrypted_content(redact: bool, key: &str, value: &Value) -> Option<String> {
    if !redact || key != ENCRYPTED_CONTENT_KEY {
        return None;
    }
    let Value::String(text) = value else {
        return None;
    };
    let length = text.encode_utf16().count();
    (length > ENCRYPTED_CONTENT_REDACTION_THRESHOLD)
        .then(|| format!("[stripped encryptedContent: {length} characters]"))
}

fn write_newline(indent: Option<usize>, depth: usize, out: &mut String) {
    if let Some(width) = indent {
        out.push('\n');
        for _ in 0..depth.saturating_mul(width) {
            out.push(' ');
        }
    }
}

fn write_js_string(text: &str, out: &mut String) {
    match serde_json::to_string(text) {
        Ok(encoded) => out.push_str(&encoded),
        Err(_) => out.push_str(""),
    }
}

fn write_js_number(number: &Number, out: &mut String) {
    match number.as_f64() {
        Some(value) if number.is_f64() && value.fract() == 0.0 && value.abs() < 1e21 => {
            if value == 0.0 {
                out.push('0');
            } else {
                out.push_str(&format!("{value:.0}"));
            }
        }
        _ => {
            let text = number.to_string();
            match text.find('e') {
                Some(position) => match text.get(position + 1..) {
                    Some(exponent) if !exponent.starts_with('-') => {
                        if let Some(prefix) = text.get(..=position) {
                            out.push_str(prefix);
                        }
                        out.push('+');
                        out.push_str(exponent);
                    }
                    _ => out.push_str(&text),
                },
                None => out.push_str(&text),
            }
        }
    }
}

fn is_blank(text: &str) -> bool {
    text.chars().all(|c| {
        matches!(
            c,
            '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
                ..='\u{200A}'
                    | '\u{2028}'
                    | '\u{2029}'
                    | '\u{202F}'
                    | '\u{205F}'
                    | '\u{3000}'
                    | '\u{FEFF}'
        )
    })
}

fn part_type(part: &Value) -> Option<&str> {
    part.get("type").and_then(Value::as_str)
}

fn parts(message: &OmMessage) -> Option<&Vec<Value>> {
    message.content.get("parts").and_then(Value::as_array)
}

pub fn is_working_memory_state_signal(message: &OmMessage) -> bool {
    if message.role != "signal" {
        return false;
    }
    let Some(signal) = message
        .content
        .get("metadata")
        .and_then(|metadata| metadata.get("signal"))
        .and_then(Value::as_object)
    else {
        return false;
    };
    let kind = match signal.get("type") {
        None | Some(Value::Null) => message.message_type.as_deref(),
        Some(value) => value.as_str(),
    };
    if kind != Some("state") {
        return false;
    }
    signal
        .get("metadata")
        .and_then(Value::as_object)
        .and_then(|metadata| metadata.get("state"))
        .and_then(Value::as_object)
        .and_then(|state| state.get("id"))
        .and_then(Value::as_str)
        == Some("working-memory")
}

pub fn find_last_completed_observation_boundary(message: &OmMessage) -> Option<usize> {
    parts(message)?.iter().rposition(|part| {
        part_type(part) == Some("data-om-observation-end")
            && part
                .get("data")
                .and_then(|data| data.get("operationType"))
                .and_then(Value::as_str)
                != Some("reflection")
    })
}

pub fn has_in_progress_observation(message: &OmMessage) -> bool {
    let Some(parts) = parts(message) else {
        return false;
    };
    let last_start = parts
        .iter()
        .rposition(|part| part_type(part) == Some("data-om-observation-start"));
    let last_end_or_failed = parts.iter().rposition(|part| {
        matches!(
            part_type(part),
            Some("data-om-observation-end" | "data-om-observation-failed")
        )
    });
    match (last_start, last_end_or_failed) {
        (Some(start), Some(end)) => start > end,
        (Some(_), None) => true,
        _ => false,
    }
}

fn get_unobserved_parts(message: &OmMessage) -> Vec<Value> {
    let Some(parts) = parts(message) else {
        return Vec::new();
    };
    match find_last_completed_observation_boundary(message) {
        None => parts
            .iter()
            .filter(|part| part_type(part) != Some("data-om-observation-start"))
            .cloned()
            .collect(),
        Some(end) => match parts.get(end + 1..) {
            Some(tail) => tail
                .iter()
                .filter(|part| {
                    !part_type(part).is_some_and(|kind| kind.starts_with("data-om-observation-"))
                })
                .cloned()
                .collect(),
            None => Vec::new(),
        },
    }
}

fn create_unobserved_message(message: &OmMessage) -> Option<OmMessage> {
    let unobserved = get_unobserved_parts(message);
    if unobserved
        .iter()
        .all(|part| part_type(part).is_some_and(|kind| kind.starts_with("data-om-")))
    {
        return None;
    }
    let Value::Object(content) = &message.content else {
        return None;
    };
    let mut content: Map<String, Value> = content.clone();
    content.insert("parts".to_owned(), Value::Array(unobserved));
    Some(OmMessage {
        content: Value::Object(content),
        ..message.clone()
    })
}

fn observed_ids<'a>(
    record: &'a ObservationalMemoryRecord,
    buffered: &'a [Value],
) -> HashSet<&'a str> {
    let mut ids = HashSet::new();
    if let Some(Value::Array(observed)) = &record.observed_message_ids {
        ids.extend(observed.iter().filter_map(Value::as_str));
    }
    for chunk in buffered {
        if let Some(Value::Array(message_ids)) = chunk.get("messageIds") {
            ids.extend(message_ids.iter().filter_map(Value::as_str));
        }
    }
    ids
}

pub fn get_unobserved_messages<'a>(
    all_messages: &'a [OmMessage],
    record: &ObservationalMemoryRecord,
    exclude_buffered: bool,
) -> Vec<Cow<'a, OmMessage>> {
    let chunks = record.buffered_chunks();
    let buffered: &[Value] = if exclude_buffered { &chunks } else { &[] };
    let observed = observed_ids(record, buffered);
    let last_observed = record.last_observed_at_ms;

    let mut result = Vec::new();
    for message in all_messages {
        if message.role == "system" || is_working_memory_state_signal(message) {
            continue;
        }
        if observed.contains(message.id.as_str()) {
            continue;
        }
        if has_in_progress_observation(message) {
            result.push(Cow::Borrowed(message));
        } else if find_last_completed_observation_boundary(message).is_some() {
            if let Some(virtual_message) = create_unobserved_message(message) {
                result.push(Cow::Owned(virtual_message));
            }
        } else {
            match (message.created_at_ms, last_observed) {
                (Some(created), Some(observed_at)) if created <= observed_at => {}
                _ => result.push(Cow::Borrowed(message)),
            }
        }
    }
    result
}
