use super::js_text::{js_number_text, safe_slice_units, utf16_len};
use super::observer_datetime::{format_observer_date, format_observer_time, observer_zone};
use super::observer_format::{
    ObserverLine, ObserverLineContext, ObserverToolFormatting, create_tool_formatting_state,
    format_observer_lines,
};
use super::prompt::{build_observer_system_prompt, built_in_extractors};
use crate::memory::om::message::OmMessage;
use serde_json::Value;
use std::borrow::Cow;

const HISTORY_HEADER: &str = "## New Message History to Observe\n\n";
const HISTORY_FOOTER: &str = "\n\n---\n\n## Your Task\n\nExtract new observations from the message history above. Do not repeat observations that are already in the previous observations. Add your new observations in the format specified in your instructions.";
const MAX_DATE_MS: u64 = 8_640_000_000_000_000;
const MAX_DATE_MS_F64: f64 = 8_640_000_000_000_000.0;
const I64_MIN_F64: f64 = -9_223_372_036_854_775_808.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObserverTextRequest {
    pub system: String,
    pub user_content: Vec<String>,
}

struct MessageLine<'a> {
    date: Option<String>,
    time: Option<String>,
    title: String,
    body: Cow<'a, str>,
    tool: bool,
}

pub fn text_request_for_messages(
    messages: &[OmMessage],
    timezone: Option<&str>,
    instruction: Option<&str>,
    previous_observations: Option<&str>,
) -> Option<ObserverTextRequest> {
    let zone = observer_zone(timezone);
    let mut context = ObserverLineContext::default();
    let system =
        build_observer_system_prompt(false, instruction, true, Some(&built_in_extractors()));
    let mut user_content = Vec::with_capacity(messages.len() + 3);
    if let Some(previous) = previous_observations.filter(|text| !text.is_empty()) {
        user_content.push(format!(
            "## Previous Observations\n\n{previous}\n\n---\n\nDo not repeat these existing observations. Your new observations will be appended to the existing observations.\n\n"
        ));
    }
    user_content.push(HISTORY_HEADER.to_owned());
    let mut tools = create_tool_formatting_state(messages);
    for (index, message) in messages.iter().enumerate() {
        let group = message_lines(message, zone, index, &mut tools)?;
        let lines: Vec<_> = group
            .iter()
            .map(|line| ObserverLine {
                date: line.date.as_deref(),
                time: line.time.as_deref(),
                title: &line.title,
                body: &line.body,
                always_show_time: line.tool,
            })
            .collect();
        let (text, next_context) = format_observer_lines(&lines, &context);
        if !text.is_empty() {
            user_content.push(text);
        }
        context = next_context;
    }
    user_content.push(HISTORY_FOOTER.to_owned());
    Some(ObserverTextRequest {
        system,
        user_content,
    })
}

fn message_lines<'a>(
    message: &'a OmMessage,
    zone: super::observer_datetime::ObserverZone,
    index: usize,
    tools: &mut ObserverToolFormatting<'_>,
) -> Option<Vec<MessageLine<'a>>> {
    let title = message_title(message)?;
    let mut lines = Vec::new();
    let mut push = |body: Cow<'a, str>, title: String, timestamp: Option<i64>, tool: bool| {
        if body.is_empty() {
            return;
        }
        let timestamp = timestamp.filter(|ms| ms.unsigned_abs() <= MAX_DATE_MS);
        lines.push(MessageLine {
            date: timestamp.map(|ms| format_observer_date(ms, zone)),
            time: timestamp.map(|ms| format_observer_time(ms, zone)),
            title,
            body,
            tool,
        });
    };
    let content = &message.content;
    if message.id.starts_with("__temporal_")
        && let Some(text) = temporal_gap_text(content)
    {
        push(text.into(), String::new(), message.created_at_ms, false);
    } else if let Some(parts) = content
        .get("parts")
        .and_then(Value::as_array)
        .filter(|parts| !parts.is_empty())
    {
        for (part_index, part) in parts.iter().enumerate() {
            let at = part_timestamp(part.get("createdAt"), message.created_at_ms);
            let part_type = part.get("type").and_then(Value::as_str)?;
            let (body, label) = match part_type {
                "text" => (part.get("text").and_then(Value::as_str)?, title.as_str()),
                "reasoning" => (part.get("reasoning").and_then(Value::as_str)?, "Reasoning"),
                "tool-invocation" => {
                    tools.render((index, part_index), part, |title, body| {
                        push(body.into(), title, at, true)
                    })?;
                    continue;
                }
                "step-start" => continue,
                kind if kind.starts_with("data-") => continue,
                _ => return None,
            };
            push(body.into(), label.to_owned(), at, false);
        }
    } else if let Some(text) = content
        .as_str()
        .or_else(|| content.get("content").and_then(Value::as_str))
    {
        push(text.into(), title, message.created_at_ms, false);
    } else if !content.is_object()
        || content.get("content").is_some()
        || content.get("parts").is_some()
    {
        return None;
    }
    Some(lines)
}

fn part_timestamp(part: Option<&Value>, fallback: Option<i64>) -> Option<i64> {
    match part {
        Some(Value::Number(number)) => {
            let integer = match number.as_i64() {
                Some(value) => Some(value),
                None => match number.as_u64() {
                    Some(value) => match i64::try_from(value) {
                        Ok(value) => Some(value),
                        Err(_) => None,
                    },
                    None => None,
                },
            };
            integer
                .or_else(|| {
                    number.as_f64().and_then(|value| {
                        if value.is_finite()
                            && value >= I64_MIN_F64
                            && value < -I64_MIN_F64
                            && value.abs() <= MAX_DATE_MS_F64
                        {
                            match value.trunc().to_string().parse::<i64>() {
                                Ok(value) => Some(value),
                                Err(_) => None,
                            }
                        } else {
                            None
                        }
                    })
                })
                .filter(|value| value.unsigned_abs() <= MAX_DATE_MS)
                .or(fallback)
        }
        Some(Value::String(value)) => match chrono::DateTime::parse_from_rfc3339(value) {
            Ok(date) => Some(date.timestamp_millis()),
            Err(_) => fallback,
        },
        _ => fallback,
    }
}

fn message_title(message: &OmMessage) -> Option<String> {
    if message.role == "signal" {
        let signal = message.content.pointer("/metadata/signal");
        if signal
            .and_then(|value| value.get("type"))
            .and_then(Value::as_str)
            == Some("user")
        {
            return Some(format!(
                "User{}",
                signal_attributes(signal.and_then(|value| value.get("attributes")))?
            ));
        }
        return Some(
            signal
                .and_then(|value| value.get("tagName"))
                .and_then(Value::as_str)
                .or_else(|| {
                    signal
                        .and_then(|value| value.get("type"))
                        .and_then(Value::as_str)
                })
                .map_or_else(|| "Signal".to_owned(), str::to_owned),
        );
    }
    if system_reminder(message) {
        return Some("system-reminder".to_owned());
    }
    let mut chars = message.role.chars();
    Some(chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().collect::<String>() + chars.as_str()
    }))
}

fn signal_attributes(attributes: Option<&Value>) -> Option<String> {
    let Some(object) = attributes.and_then(Value::as_object) else {
        return Some(String::new());
    };
    let mut entries: Vec<_> = object
        .iter()
        .filter(|(key, value)| {
            let mut chars = key.chars();
            chars
                .next()
                .is_some_and(|first| first == '_' || first.is_ascii_alphabetic())
                && chars.all(|ch| ch == '_' || ch == '.' || ch == '-' || ch.is_ascii_alphanumeric())
                && (value.is_string() || value.is_number() || value.is_boolean())
        })
        .collect();
    entries.sort_by_key(|(left, _)| *left);
    let rendered = entries
        .into_iter()
        .take(8)
        .map(|(key, value)| {
            let text = match value {
                Value::String(text) => Cow::Borrowed(text.as_str()),
                Value::Bool(value) => Cow::Owned(value.to_string()),
                Value::Number(value) => Cow::Owned(
                    value
                        .as_f64()
                        .map_or_else(|| value.to_string(), js_number_text),
                ),
                _ => return None,
            };
            let text = if utf16_len(&text) > 80 {
                Cow::Owned(format!("{}...", safe_slice_units(&text, 80)))
            } else {
                text
            };
            let encoded = match serde_json::to_string(&text) {
                Ok(encoded) => encoded,
                Err(_) => return None,
            };
            Some(format!("{key}={encoded}"))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(if rendered.is_empty() {
        String::new()
    } else {
        format!(" ({})", rendered.join(" "))
    })
}

fn system_reminder(message: &OmMessage) -> bool {
    let Some(content) = message.content.as_object() else {
        return false;
    };
    let metadata = content.get("metadata");
    if message.role != "user" {
        return false;
    }
    if metadata.is_some_and(|value| {
        value.get("systemReminder").is_some_and(Value::is_object)
            || value.get("dynamicAgentsMdReminder").is_some()
    }) {
        return true;
    }
    content
        .get("parts")
        .and_then(Value::as_array)
        .and_then(|parts| {
            parts
                .iter()
                .find(|part| part.get("type").and_then(Value::as_str) == Some("text"))
        })
        .and_then(|part| part.get("text"))
        .and_then(Value::as_str)
        .is_some_and(|text| text.starts_with("<system-reminder"))
}

fn temporal_gap_text(content: &Value) -> Option<&str> {
    content
        .pointer("/metadata/reminderType")
        .and_then(Value::as_str)
        .filter(|kind| *kind == "temporal-gap")
        .and_then(|_| content.pointer("/metadata/gapText"))
        .and_then(Value::as_str)
        .or_else(|| {
            let reminder = content.pointer("/metadata/systemReminder")?;
            (reminder.get("type")?.as_str()? == "temporal-gap")
                .then(|| reminder.get("gapText")?.as_str())?
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use serde_json::json;

    fn at(hour: u32, minute: u32) -> Option<i64> {
        chrono_tz::America::Chicago
            .with_ymd_and_hms(2026, 12, 13, hour, minute, 0)
            .single()
            .map(|time| time.timestamp_millis())
    }

    #[test]
    fn part_times_fall_back_to_message_time_and_render_roles_like_scarlett() {
        let timestamp = at(15, 19).unwrap_or_default();
        let message = OmMessage {
            id: "parts".to_owned(),
            role: "assistant".to_owned(),
            message_type: None,
            created_at_ms: Some(timestamp),
            content: json!({"parts":[
                {"type":"text","text":"later","createdAt":at(15, 20)},
                {"type":"text","text":"fallback","createdAt":"invalid"},
                {"type":"reasoning","reasoning":"thought"}
            ]}),
        };
        let request = text_request_for_messages(&[message], Some("America/Chicago"), None, None);
        assert_eq!(
            request
                .as_ref()
                .and_then(|request| request.user_content.get(1))
                .map(String::as_str),
            Some(
                "Dec 13 2026:\nAssistant (3:20 PM): later\nAssistant (3:19 PM): fallback\nReasoning: thought"
            )
        );
        let plain = OmMessage {
            id: "plain".to_owned(),
            role: "user".to_owned(),
            message_type: None,
            created_at_ms: Some(timestamp),
            content: Value::String("plain content".to_owned()),
        };
        let request = text_request_for_messages(&[plain], Some("America/Chicago"), None, None);
        assert_eq!(
            request
                .as_ref()
                .and_then(|request| request.user_content.get(1))
                .map(String::as_str),
            Some("Dec 13 2026:\nUser (3:19 PM): plain content")
        );
    }

    #[test]
    fn unsupported_parts_are_rejected_instead_of_dropped() {
        for part in [
            json!({"type":"image","image":"data:image/png;base64,AA=="}),
            json!({"type":"tool-invocation"}),
            json!({"type":"tool-invocation","toolInvocation":{
                "toolCallId":"img","toolName":"preview","state":"result","result":{
                    "type":"content","value":[{"type":"image-url","url":"https://example.invalid/card.png"}]
                }
            }}),
        ] {
            let message = OmMessage {
                id: "attachment".to_owned(),
                role: "user".to_owned(),
                message_type: None,
                created_at_ms: Some(0),
                content: json!({"parts":[{"type":"text","text":"keep"},part]}),
            };
            assert!(text_request_for_messages(&[message], Some("UTC"), None, None).is_none());
        }
    }

    #[test]
    fn prior_memory_precedes_history_and_each_message_keeps_its_own_block()
    -> Result<(), &'static str> {
        let message = |text: &str| OmMessage {
            id: "history".into(),
            role: "user".into(),
            message_type: None,
            content: Value::String(text.into()),
            created_at_ms: at(15, 19),
        };
        let request = text_request_for_messages(
            &[message("hello"), message(""), message("hello")],
            Some("America/Chicago"),
            None,
            Some("Prior note"),
        )
        .ok_or("plain text history")?;
        assert_eq!(
            request.user_content,
            [
                "## Previous Observations\n\nPrior note\n\n---\n\nDo not repeat these existing observations. Your new observations will be appended to the existing observations.\n\n",
                HISTORY_HEADER,
                "Dec 13 2026:\nUser (3:19 PM): hello",
                "User: hello",
                HISTORY_FOOTER
            ]
        );
        Ok(())
    }
}
