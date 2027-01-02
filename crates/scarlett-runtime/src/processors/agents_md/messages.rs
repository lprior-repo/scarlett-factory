use std::sync::OnceLock;

use regex::Regex;
use serde_json::{Map, Value};

use crate::processors::js_string::js_trim;

pub const PATH_FIELDS: [&str; 7] = [
    "path",
    "file",
    "filePath",
    "target",
    "targetPath",
    "dest",
    "destination",
];

pub const OLDER_REMINDER_METADATA_KEY: &str = "dynamicAgentsMdReminder";

fn is_record(value: &Value) -> bool {
    value.is_object() || value.is_array()
}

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

pub fn metadata_reminder_path(message: &Value) -> Result<Option<String>, String> {
    let content = match message.get("content").filter(|content| !content.is_null()) {
        Some(content) => content,
        None => return Err("agents-md injector: message content is missing".to_owned()),
    };
    let Some(metadata) = content.get("metadata").filter(|m| is_record(m)) else {
        return Ok(None);
    };
    let reminder = [
        metadata.get("systemReminder"),
        metadata.get(OLDER_REMINDER_METADATA_KEY),
        metadata.get("signal").and_then(|s| s.get("attributes")),
    ]
    .into_iter()
    .flatten()
    .find(|candidate| is_record(candidate));
    let reminder = match reminder {
        Some(reminder) => reminder,
        None => metadata,
    };
    Ok(match reminder.get("path").and_then(Value::as_str) {
        Some(path) => Some(path.to_owned()),
        None => None,
    })
}

pub fn extract_reminder_path(text: &str) -> Option<String> {
    static PATH_ATTR: OnceLock<Regex> = OnceLock::new();
    let start = text.find("<system-reminder")?;
    let rest = text.get(start..)?;
    let end = start + rest.find('>')?;
    let tag = text.get(start..=end)?;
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
                let value = match invocation.get("args") {
                    Some(args) => args.clone(),
                    None => Value::Null,
                };
                args.push(value);
            }
        }
    }
    args
}

pub fn parse_invocation_args(args: &Value) -> Option<Map<String, Value>> {
    match args {
        Value::Object(map) => Some(map.clone()),
        Value::String(text) => match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(map)) => Some(map),
            _ => None,
        },
        _ => None,
    }
}

pub fn path_field_values(args: &Map<String, Value>) -> Vec<&str> {
    PATH_FIELDS
        .iter()
        .filter_map(|field| args.get(*field).and_then(Value::as_str))
        .filter(|value| !js_trim(value).is_empty())
        .collect()
}
