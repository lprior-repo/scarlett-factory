//! Reads the message shapes the AGENTS.md injector inspects: text parts, reminder metadata,
//! and completed tool invocations whose arguments name a path.

use std::sync::OnceLock;

use regex::Regex;
use serde_json::{Map, Value};

use crate::js_string::js_trim;

/// Tool-argument fields that may name a file or directory, in the dist's probe order.
pub const PATH_FIELDS: [&str; 7] = [
    "path",
    "file",
    "filePath",
    "target",
    "targetPath",
    "dest",
    "destination",
];

/// Legacy metadata key written before `systemReminder`.
pub const LEGACY_REMINDER_METADATA_KEY: &str = "dynamicAgentsMdReminder";

fn is_record(value: &Value) -> bool {
    value.is_object() || value.is_array()
}

/// Joins the text parts of a message with newlines, as the dist's `getMessageText` does.
pub fn message_text(message: &Value) -> String {
    let Some(parts) = message
        .get("content")
        .and_then(|content| content.get("parts"))
        .and_then(Value::as_array)
    else {
        return String::new();
    };
    parts
        .iter()
        .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|part| part.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Reads the reminder path recorded in message metadata.
///
/// Errors when the message has no `content` object: the dist dereferences `content.metadata`
/// unconditionally for user and signal messages, so that state makes the whole run fail.
pub fn metadata_reminder_path(message: &Value) -> Result<Option<String>, String> {
    let content = message
        .get("content")
        .filter(|content| !content.is_null())
        .ok_or_else(|| "agents-md injector: message content is missing".to_owned())?;
    let Some(metadata) = content.get("metadata").filter(|m| is_record(m)) else {
        return Ok(None);
    };
    let reminder = [
        metadata.get("systemReminder"),
        metadata.get(LEGACY_REMINDER_METADATA_KEY),
        metadata.get("signal").and_then(|s| s.get("attributes")),
    ]
    .into_iter()
    .flatten()
    .find(|candidate| is_record(candidate))
    .unwrap_or(metadata);
    Ok(reminder
        .get("path")
        .and_then(Value::as_str)
        .map(str::to_owned))
}

/// Extracts the `path="…"` attribute of the first `<system-reminder` tag in `text`.
pub fn extract_reminder_path(text: &str) -> Option<String> {
    static PATH_ATTR: OnceLock<Regex> = OnceLock::new();
    let start = text.find("<system-reminder")?;
    let end = start + text[start..].find('>')?;
    let tag = &text[start..=end];
    let pattern = PATH_ATTR.get_or_init(|| {
        #[expect(
            clippy::expect_used,
            reason = "constant pattern, exercised by the vector replay"
        )]
        Regex::new(r#"(?-u:\b)path="([^"]+)""#).expect("constant pattern compiles")
    });
    let captured = pattern.captures(tag)?.get(1)?.as_str();
    Some(decode_xml_entities(captured))
}

fn decode_xml_entities(value: &str) -> String {
    value
        .replace("&quot;", "\"")
        .replace("&gt;", ">")
        .replace("&lt;", "<")
        .replace("&amp;", "&")
}

/// Arguments of every completed tool invocation, newest first, mirroring `getCompletedToolCalls`.
pub fn completed_tool_args(messages: &[Value]) -> Vec<Value> {
    let mut args = Vec::new();
    for message in messages.iter().rev() {
        let Some(parts) = message
            .get("content")
            .and_then(|content| content.get("parts"))
            .and_then(Value::as_array)
        else {
            continue;
        };
        for part in parts.iter().rev() {
            if part.get("type").and_then(Value::as_str) != Some("tool-invocation") {
                continue;
            }
            let Some(invocation) = part.get("toolInvocation") else {
                continue;
            };
            let completed = invocation.get("state").and_then(Value::as_str) == Some("result");
            let has_id = invocation.get("toolCallId").is_some_and(Value::is_string);
            if completed && has_id {
                args.push(invocation.get("args").cloned().unwrap_or(Value::Null));
            }
        }
    }
    args
}

/// Tool arguments as an object. A string is parsed as JSON; anything else yields no fields.
pub fn parse_invocation_args(args: &Value) -> Option<Map<String, Value>> {
    match args {
        Value::Object(map) => Some(map.clone()),
        Value::String(text) => match serde_json::from_str::<Value>(text).ok()? {
            Value::Object(map) => Some(map),
            _ => None,
        },
        _ => None,
    }
}

/// Non-blank string-valued path fields of `args`, in probe order, untrimmed.
pub fn path_field_values(args: &Map<String, Value>) -> Vec<&str> {
    PATH_FIELDS
        .iter()
        .filter_map(|field| args.get(*field).and_then(Value::as_str))
        .filter(|value| !js_trim(value).is_empty())
        .collect()
}
