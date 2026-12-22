use serde_json::Value;

use crate::slack::js::{js_trim, js_trim_end};

pub const EARLY_TYPING_STATUS: &str = "is thinking...";
pub const MUTED_KEY: &str = "factory_muted";

pub fn raw_team_id(raw: &Value) -> Option<&str> {
    let object = raw.as_object()?;
    if let Some(id) = object
        .get("team_id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    {
        return Some(id);
    }
    if let Some(id) = object
        .get("team")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
    {
        return Some(id);
    }
    object
        .get("team")
        .and_then(Value::as_object)
        .and_then(|team| team.get("id"))
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
}

pub fn typed_text(text: &str, raw_text: Option<&str>) -> String {
    let source = raw_text.unwrap_or(text);
    let without_mentions = strip_slack_tokens(source);
    let without_handles = strip_handles(&without_mentions);
    js_trim(&without_handles).to_owned()
}

pub fn mute_command(text: &str, raw_text: Option<&str>) -> Option<&'static str> {
    let typed = typed_text(text, raw_text);
    let rest = js_trim_end(&typed)
        .trim_end_matches(['.', '!'])
        .to_lowercase();
    match rest.as_str() {
        "mute" => Some("mute"),
        "unmute" => Some("unmute"),
        _ => None,
    }
}

fn strip_slack_tokens(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut index = 0;
    while index < source.len() {
        if let Some(end) = slack_token_end(source, index) {
            out.push(' ');
            index = end;
            continue;
        }
        let next = index + char_len_at(source, index);
        out.push_str(&source[index..next]);
        index = next;
    }
    out
}

fn slack_token_end(source: &str, index: usize) -> Option<usize> {
    let rest = &source[index..];
    if let Some(after) = rest.strip_prefix("<@") {
        let close = after.find('>')?;
        return (close > 0).then(|| index + 2 + close + 1);
    }
    let after = rest.strip_prefix("<!")?;
    let matched = ["here", "channel", "everyone", "subteam^"]
        .iter()
        .any(|word| after.starts_with(word));
    if !matched {
        return None;
    }
    let close = after.find('>')?;
    Some(index + 2 + close + 1)
}

fn strip_handles(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len());
    let mut index = 0;
    while index < bytes.len() {
        let preceded_by_word = index > 0 && is_ascii_word(bytes[index - 1]);
        if bytes[index] == b'@' && !preceded_by_word {
            let run = bytes[index + 1..]
                .iter()
                .take_while(|byte| is_ascii_word(**byte) || **byte == b'.' || **byte == b'-')
                .count();
            if run > 0 {
                out.push(' ');
                index += 1 + run;
                continue;
            }
        }
        let next = index + char_len_at(source, index);
        out.push_str(&source[index..next]);
        index = next;
    }
    out
}

fn is_ascii_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn char_len_at(source: &str, index: usize) -> usize {
    source[index..].chars().next().map_or(1, char::len_utf8)
}

pub fn thread_branch(thread_id: &str) -> String {
    let segment = thread_id
        .split(':')
        .rev()
        .find(|segment| !segment.is_empty())
        .unwrap_or(thread_id);
    let mut branch = String::from("slack/");
    for ch in segment.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '/' | '-') {
            branch.push(ch);
        } else {
            for _ in 0..ch.len_utf16() {
                branch.push('-');
            }
        }
    }
    branch
}

#[derive(Debug, Clone, PartialEq)]
pub enum Thrown {
    Text(String),
    Object {
        message: Option<String>,
        cause: Option<Box<Thrown>>,
    },
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorDetails {
    pub message: String,
    pub cause: Option<String>,
}

pub fn pre_dispatch_error_details(error: &Thrown) -> ErrorDetails {
    let message = read_message(error).unwrap_or_else(|| "Unknown error".to_owned());
    let cause = match error {
        Thrown::Object {
            cause: Some(cause), ..
        } => read_message(cause),
        _ => None,
    };
    ErrorDetails { message, cause }
}

fn read_message(value: &Thrown) -> Option<String> {
    match value {
        Thrown::Text(text) => (!text.is_empty()).then(|| text.clone()),
        Thrown::Object { message, .. } => message.clone().filter(|text| !text.is_empty()),
        Thrown::Other => None,
    }
}
