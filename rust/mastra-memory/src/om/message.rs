//! Message counting and the unobserved-message filter of `@mastra/memory` (`dist/src-CHDmfrJu.js`).
//!
//! - `countMessage` (`:29985`), `countNonAttachmentPart` (`:29869`), `countToolCallSignature` (`:29845`),
//!   `serializePartForTokenCounting` (`:28772`), `stringifyToolResult` (`:26352`), `countMessages` (`:30038`).
//! - `getUnobservedMessages` (`:38869`), `createUnobservedMessage` (`:38847`), `getUnobservedParts` (`:30617`),
//!   `findLastCompletedObservationBoundary` (`:30602`), `hasInProgressObservation` (`:38763`),
//!   `isWorkingMemoryStateSignal` (`:37922`).
//!
//! Image and file attachments, and tool results carrying image or file content, need the model-specific
//! attachment estimators, which are not ported; they return `OmError::UnsupportedPart`.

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

/// A `MastraDBMessage` as the observer sees it. `content` is the message's JSON `content` object
/// (format 2 with `parts`, or format 1 with `content`), or a bare string.
#[derive(Clone, Debug, PartialEq)]
pub struct OmMessage {
    pub id: String,
    pub role: String,
    pub message_type: Option<String>,
    pub created_at_ms: Option<i64>,
    pub content: Value,
}

/// Token contribution of one part, as `countNonAttachmentPart` returns it.
#[derive(Default)]
struct PartCount {
    tokens: u64,
    overhead_delta: i64,
    extra_messages: u64,
}

impl PartCount {
    fn plain(tokens: u64) -> Self {
        Self {
            tokens,
            ..Self::default()
        }
    }
}

/// `countMessage(message)`, rounded as `Math.round(payloadTokens + overhead)`.
pub fn count_message(message: &OmMessage) -> Result<i64, OmError> {
    let mut payload = estimate_text(&message.role);
    let mut overhead = TOKENS_PER_MESSAGE;
    let mut extra_messages: u64 = 0;
    match &message.content {
        Value::String(_) => {
            payload += count_js_string(&message.content, "message.content")?;
        }
        Value::Object(content) => {
            if let Some(parts) = content.get("parts").and_then(Value::as_array) {
                for part in parts {
                    let count = count_part(part)?;
                    payload += count.tokens;
                    overhead += count.overhead_delta as f64;
                    extra_messages += count.extra_messages;
                }
            } else if let Some(text) = content.get("content") {
                payload += count_js_string(text, "message.content.content")?;
            }
        }
        _ => {}
    }
    if extra_messages > 0 {
        overhead += extra_messages as f64 * TOKENS_PER_MESSAGE;
    }
    Ok(js_round(payload as f64 + overhead) as i64)
}

/// `countMessages(messages)`: an empty list counts as zero; otherwise the conversation overhead
/// is added once.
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

/// `countString(text)` for a JSON value. Falsy values count as zero, as `countString` returns 0
/// before estimating; a truthy non-string is not counted here.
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

/// `countNonAttachmentPart` after `countAttachmentPartSync` declined the part.
fn count_part(part: &Value) -> Result<PartCount, OmError> {
    let kind = part_type(part);
    if let Some(kind @ ("image" | "file")) = kind {
        return Err(OmError::UnsupportedPart(kind.to_owned()));
    }
    if kind == Some("text") {
        let text = part.get("text").unwrap_or(&NULL);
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

/// The `tool-invocation` branch of `countNonAttachmentPart`. `None` when the state is not one of the
/// counted states, so the part falls through to whole-part serialization as in Mastra.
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
            count.extra_messages = 1;
            count.tokens += count_js_string(
                approval_reason(invocation),
                "toolInvocation.approval.reason",
            )?;
            count
        }
        Some("result") => {
            let mut count = count_tool_call_signature(invocation)?;
            count.extra_messages = 1;
            match tool_result_for_counting(part, invocation) {
                Some(result) if result.as_str().is_none_or(|text| !is_blank(text)) => {
                    if has_attachment_content(result) {
                        return Err(OmError::UnsupportedPart(
                            "tool-result attachment content".to_owned(),
                        ));
                    }
                    let serialized = stringify_tool_result(result);
                    count.tokens += estimate_text(&serialized);
                    if !result.is_string() {
                        count.overhead_delta -= 12;
                    }
                }
                _ => {
                    let error_text = tool_error_text(invocation);
                    let is_error = invocation.get("isError").is_some_and(is_truthy);
                    let fallback = match (is_error, is_blank(&error_text)) {
                        (true, true) => TOOL_EXECUTION_FAILED.to_owned(),
                        (true, false) => error_text,
                        (false, _) => EMPTY_TOOL_RESULT.to_owned(),
                    };
                    count.tokens += estimate_text(&fallback);
                }
            }
            count
        }
        Some("output-denied") => {
            let mut count = count_tool_call_signature(invocation)?;
            count.extra_messages = 1;
            let reason = match approval_reason(invocation) {
                Value::Null => TOOL_CALL_NOT_APPROVED,
                Value::String(text) if !is_blank(text) => text,
                Value::String(_) => TOOL_CALL_NOT_APPROVED,
                _ => return Err(OmError::InvalidField("toolInvocation.approval.reason")),
            };
            count.tokens += estimate_text(reason);
            count
        }
        Some("output-error") => {
            let mut count = count_tool_call_signature(invocation)?;
            count.extra_messages = 1;
            let error_text = tool_error_text(invocation);
            let message = if is_blank(&error_text) {
                TOOL_EXECUTION_FAILED.to_owned()
            } else {
                error_text
            };
            count.tokens += estimate_text(&message);
            count
        }
        _ => return Ok(None),
    };
    Ok(Some(count))
}

/// `countToolCallSignature`: tool name, then the arguments (a string is counted as text; any other
/// value as its JSON, which lowers the per-message overhead by 12).
fn count_tool_call_signature(invocation: &Value) -> Result<PartCount, OmError> {
    let mut count = PartCount::plain(count_js_string(
        invocation.get("toolName").unwrap_or(&NULL),
        "toolInvocation.toolName",
    )?);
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

/// `resolveToolResultValue`: the stored model output when present and not nullish, otherwise the
/// invocation's `result` (`None` when the key is absent, as `undefined` is in JavaScript).
fn tool_result_for_counting<'a>(part: &'a Value, invocation: &'a Value) -> Option<&'a Value> {
    part.pointer("/providerMetadata/mastra/modelOutput")
        .filter(|value| !value.is_null())
        .or_else(|| invocation.get("result"))
}

fn approval_reason(invocation: &Value) -> &Value {
    invocation
        .get("approval")
        .and_then(|approval| approval.get("reason"))
        .unwrap_or(&NULL)
}

/// `toolErrorTextToString`: nullish is empty, a string is itself, anything else is serialized.
fn tool_error_text(invocation: &Value) -> String {
    match invocation.get("errorText") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => stringify_tool_result(other),
    }
}

/// `countMultimodalToolResultContent` gate: a result whose `content` (or `type: "content"` value)
/// array holds an attachment part.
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

/// `serializePartForTokenCounting`: compact JSON of the part with `providerMetadata.mastra.tokenEstimate`
/// removed, and emptied `mastra` / `providerMetadata` objects dropped.
fn serialize_part_for_counting(part: &Value) -> String {
    let Value::Object(fields) = part else {
        return compact_json(part);
    };
    let has_estimate = part
        .pointer("/providerMetadata/mastra/tokenEstimate")
        .is_some_and(is_truthy);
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
    if let Some(Value::Object(mastra)) = provider.get_mut("mastra") {
        mastra.shift_remove("tokenEstimate");
        if mastra.is_empty() {
            provider.shift_remove("mastra");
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

/// `JSON.stringify(value)`.
fn compact_json(value: &Value) -> String {
    let mut out = String::new();
    write_json(value, None, false, 0, &mut out);
    out
}

/// `stringifyToolResult`: a string is itself; anything else is `JSON.stringify(value, redact, 2)`.
pub fn stringify_tool_result(value: &Value) -> String {
    if let Value::String(text) = value {
        return text.clone();
    }
    let mut out = String::new();
    write_json(value, Some(2), true, 0, &mut out);
    out
}

/// `JSON.stringify` of a JSON value. `indent` is the per-level width of pretty output. `redact`
/// applies `redactEncryptedContent`: a long `encryptedContent` string becomes a length marker.
fn write_json(value: &Value, indent: Option<usize>, redact: bool, depth: usize, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Number(number) => write_js_number(number, out),
        Value::String(text) => write_js_string(text, out),
        Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_newline(indent, depth + 1, out);
                write_json(item, indent, redact, depth + 1, out);
            }
            write_newline(indent, depth, out);
            out.push(']');
        }
        Value::Object(fields) => {
            if fields.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            for (index, (key, item)) in fields.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_newline(indent, depth + 1, out);
                write_js_string(key, out);
                out.push(':');
                if indent.is_some() {
                    out.push(' ');
                }
                match redacted_encrypted_content(redact, key, item) {
                    Some(marker) => write_js_string(&marker, out),
                    None => write_json(item, indent, redact, depth + 1, out),
                }
            }
            write_newline(indent, depth, out);
            out.push('}');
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
        for _ in 0..depth * width {
            out.push(' ');
        }
    }
}

fn write_js_string(text: &str, out: &mut String) {
    // serde_json escapes exactly as JSON.stringify does for any Rust string.
    out.push_str(&serde_json::to_string(text).unwrap_or_default());
}

/// JavaScript's number-to-string for JSON numbers: integral doubles print without a fraction, and
/// positive exponents carry a `+`.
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
                Some(position) if !text[position + 1..].starts_with('-') => {
                    out.push_str(&text[..=position]);
                    out.push('+');
                    out.push_str(&text[position + 1..]);
                }
                _ => out.push_str(&text),
            }
        }
    }
}

/// JavaScript truthiness for a JSON value.
fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// True when `text.trim()` is empty under JavaScript's whitespace set.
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

/// `isWorkingMemoryStateSignal`.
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

/// `findLastCompletedObservationBoundary`: index of the last `data-om-observation-end` part that is
/// not a reflection, if any.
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

/// `hasInProgressObservation`: the last start marker comes after the last end or failed marker.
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

/// `getUnobservedParts`: parts after the last completed observation, or every part except start
/// markers when no observation completed.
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
        Some(end) => parts[end + 1..]
            .iter()
            .filter(|part| {
                !part_type(part).is_some_and(|kind| kind.starts_with("data-om-observation-"))
            })
            .cloned()
            .collect(),
    }
}

/// `createUnobservedMessage`: a copy holding only the unobserved parts, or `None` when every
/// remaining part is an observation marker (or there are none).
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

/// Ids the record already observed, plus (when `exclude_buffered`) the ids in buffered chunks.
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

/// `getUnobservedMessages(allMessages, record, opts)`. `exclude_buffered` is `opts.excludeBuffered`;
/// the status path passes `false`.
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
