use std::collections::HashSet;

use chrono::{DateTime, Utc};
use serde_json::{Map, Value};


#[derive(Clone, Debug)]
pub(super) struct Include {
    pub id: String,
    pub thread_id: Option<String>,
    pub previous: usize,
    pub next: usize,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Filter {
    pub date_start: Option<DateTime<Utc>>,
    pub date_start_exclusive: bool,
    pub date_end: Option<DateTime<Utc>>,
    pub date_end_exclusive: bool,
    pub roles: Option<Vec<String>>,
    pub metadata: Option<Map<String, Value>>,
}

fn parse_date(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|date| date.with_timezone(&Utc))
        .or_else(|| {
            chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S%.fZ")
                .ok()
                .map(|date| DateTime::from_naive_utc_and_offset(date, Utc))
        })
}

fn parse_include(raw: &str) -> Result<Vec<Include>, ()> {
    let array = serde_json::from_str::<Vec<Value>>(raw).map_err(|_| ())?;
    let mut includes = Vec::with_capacity(array.len());
    for entry in array {
        let Some(object) = entry.as_object() else {
            return Err(());
        };
        let Some(id) = object.get("id").and_then(Value::as_str).filter(|id| !id.is_empty()) else {
            return Err(());
        };
        let thread_id = match object.get("threadId") {
            Some(Value::String(value)) => Some(value.clone()),
            Some(_) => return Err(()),
            None => None,
        };
        let mut previous = 0usize;
        let mut next = 0usize;
        for (key, count) in [("withPreviousMessages", &mut previous), ("withNextMessages", &mut next)] {
            match object.get(key) {
                Some(Value::Number(number)) if number.as_u64().is_some() => {
                    *count = number.as_u64().unwrap() as usize;
                }
                Some(_) => return Err(()),
                None => {}
            }
        }
        includes.push(Include {
            id: id.to_owned(),
            thread_id,
            previous,
            next,
        });
    }
    Ok(includes)
}

fn parse_filter(raw: &str) -> Result<Filter, ()> {
    let object = serde_json::from_str::<Map<String, Value>>(raw).map_err(|_| ())?;
    let mut filter = Filter::default();
    if let Some(date_range) = object.get("dateRange") {
        let Some(range) = date_range.as_object() else {
            return Err(());
        };
        if let Some(start) = range.get("start") {
            let Some(start) = start.as_str().and_then(parse_date) else {
                return Err(());
            };
            filter.date_start = Some(start);
            filter.date_start_exclusive = range
                .get("startExclusive")
                .and_then(Value::as_bool)
                .ok_or(())?;
        }
        if let Some(end) = range.get("end") {
            let Some(end) = end.as_str().and_then(parse_date) else {
                return Err(());
            };
            filter.date_end = Some(end);
            filter.date_end_exclusive = range.get("endExclusive").and_then(Value::as_bool).ok_or(())?;
        }
    }
    if let Some(roles) = object.get("roles") {
        let Some(array) = roles.as_array() else {
            return Err(());
        };
        let mut roles = Vec::with_capacity(array.len());
        for role in array {
            let Some(role) = role.as_str() else {
                return Err(());
            };
            roles.push(role.to_owned());
        }
        filter.roles = Some(roles);
    }
    if let Some(metadata) = object.get("metadata") {
        let Some(metadata) = metadata.as_object() else {
            return Err(());
        };
        for value in metadata.values() {
            if !value.is_string() && !value.is_number() && !value.is_boolean() && !value.is_null() {
                return Err(());
            }
        }
        filter.metadata = Some(metadata.clone());
    }
    Ok(filter)
}

fn message_time(message: &Value) -> Option<DateTime<Utc>> {
    message["createdAt"]
        .as_str()
        .and_then(|raw| DateTime::parse_from_rfc3339(raw).ok())
        .map(|date| date.with_timezone(&Utc))
}

fn compare_messages(left: &Value, right: &Value) -> std::cmp::Ordering {
    message_time(left)
        .cmp(&message_time(right))
        .then_with(|| left["id"].as_str().cmp(&right["id"].as_str()))
}

fn content_object(message: &Value) -> Option<Value> {
    match &message["content"] {
        Value::Object(_) => Some(message["content"].clone()),
        Value::String(raw) => serde_json::from_str(raw).ok(),
        _ => None,
    }
}

fn metadata_matches(message: &Value, metadata: &Map<String, Value>) -> bool {
    let Some(content) = content_object(message) else {
        return false;
    };
    let Some(metadata) = content.get("metadata").and_then(Value::as_object) else {
        return false;
    };
    metadata
        .iter()
        .all(|(key, expected)| metadata.get(key) == Some(expected))
}

fn apply_filter(messages: Vec<Value>, filter: &Filter) -> Vec<Value> {
    messages
        .into_iter()
        .filter(|message| {
            if let Some(start) = filter.date_start {
                let Some(created) = message_time(message) else {
                    return false;
                };
                if filter.date_start_exclusive {
                    if created <= start {
                        return false;
                    }
                } else if created < start {
                    return false;
                }
            }
            if let Some(end) = filter.date_end {
                let Some(created) = message_time(message) else {
                    return false;
                };
                if filter.date_end_exclusive {
                    if created >= end {
                        return false;
                    }
                } else if created > end {
                    return false;
                }
            }
            if let Some(roles) = &filter.roles
                && !roles.iter().any(|role| message["role"].as_str() == Some(role.as_str()))
            {
                return false;
            }
            if let Some(metadata) = &filter.metadata
                && !metadata_matches(message, metadata)
            {
                return false;
            }
            true
        })
        .collect()
}

fn apply_include(all: &[Value], includes: &[Include]) -> Vec<Value> {
    let mut included = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for include in includes {
        let Some(target) = all.iter().position(|message| {
            message["id"].as_str() == Some(include.id.as_str())
                && include.thread_id.as_ref().map_or(true, |thread_id| {
                    message["threadId"].as_str() == Some(thread_id.as_str())
                })
        }) else {
            continue;
        };
        let thread_id = all[target]["threadId"].as_str().unwrap_or_default();
        let mut window: Vec<&Value> = all
            .iter()
            .filter(|message| message["threadId"].as_str() == Some(thread_id))
            .collect();
        window.sort_by(compare_messages);
        let position = window.iter().position(|message| {
            message["id"].as_str() == Some(include.id.as_str())
        });
        let Some(position) = position else {
            continue;
        };
        let start = position.saturating_sub(include.previous);
        let end = (position + 1 + include.next).min(window.len());
        for message in &window[start..end] {
            if seen.insert(message["id"].as_str().unwrap_or_default()) {
                included.push((*message).clone());
            }
        }
    }
    included
}

pub(super) fn parse_include_query(raw: &str) -> Result<Option<Vec<Include>>, ()> {
    Ok(Some(parse_include(raw)?))
}

pub(super) fn parse_filter_query(raw: &str) -> Result<Option<Filter>, ()> {
    Ok(Some(parse_filter(raw)?))
}

pub(super) fn apply_include_to_page(
    page: Vec<Value>,
    all: &[Value],
    includes: &[Include],
    descending: bool,
) -> Vec<Value> {
    let mut messages = page;
    let mut seen: HashSet<String> = messages
        .iter()
        .filter_map(|message| message["id"].as_str().map(str::to_owned))
        .collect();
    for message in apply_include(all, includes) {
        if seen.insert(message["id"].as_str().unwrap_or_default().to_owned()) {
            messages.push(message);
        }
    }
    if descending {
        messages.sort_by(|left, right| compare_messages(right, left));
    } else {
        messages.sort_by(compare_messages);
    }
    messages
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn message(id: &str, created: &str, role: &str, metadata: Value) -> Value {
        json!({"id":id,"threadId":"thread","resourceId":"resource","role":role,"createdAt":created,"content":{"metadata":metadata}})
    }

    #[test]
    fn include_parses_windows_and_rejects_malformed() {
        let parsed = parse_include(r#"[{"id":"m1","withPreviousMessages":2,"withNextMessages":1}]"#).unwrap();
        assert_eq!(parsed[0].previous, 2);
        assert_eq!(parsed[0].next, 1);
        assert!(parse_include(r#"[{"withPreviousMessages":1}]"#).is_err());
        assert!(parse_include(r#"{"id":"m1"}"#).is_err());
    }

    #[test]
    fn filter_applies_date_roles_and_metadata() {
        let messages = vec![
            message("a", "2026-01-01T00:00:00.000Z", "user", json!({"kind":"x"})),
            message("b", "2026-01-02T00:00:00.000Z", "assistant", json!({"kind":"y"})),
        ];
        let mut filter = Filter::default();
        filter.date_start = parse_date("2026-01-02T00:00:00Z");
        filter.roles = Some(vec!["assistant".into()]);
        filter.metadata = Some(Map::from_iter([("kind".into(), json!("y"))]));
        let filtered = apply_filter(messages, &filter);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0]["id"], "b");
    }

    #[test]
    fn include_window_includes_surrounding_messages() {
        let all: Vec<Value> = (0..5)
            .map(|index| message(&format!("m{index}"), &format!("2026-01-0{}T00:00:00.000Z", index + 1), "user", json!({})))
            .collect();
        let includes = vec![Include {
            id: "m2".into(),
            thread_id: None,
            previous: 1,
            next: 2,
        }];
        let included = apply_include(&all, &includes);
        assert_eq!(included.len(), 4);
        assert_eq!(included[0]["id"], "m1");
        assert_eq!(included[3]["id"], "m4");
    }
}
