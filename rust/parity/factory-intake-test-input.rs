//! Test-specific fields of the intake draft schema.
use super::{
    Draft, EVENTS, Issues, Map, Value, array_limit, enum_string, is_whitespace, optional_bool,
    parse_draft_fields, string_limit, type_error, uuid,
};

pub(in super::super) enum ItemKey<'a> {
    Id(&'a str),
    Url(&'a str),
}

pub(in super::super) struct Test<'a> {
    pub(in super::super) draft: Draft<'a>,
    pub(in super::super) item: ItemKey<'a>,
    pub(in super::super) event: Option<Value>,
}

pub(in super::super) fn parse_test(value: &Value) -> Result<Test<'_>, String> {
    let Some(object) = value.as_object() else {
        return Err(type_error("object", value));
    };
    let mut issues = Issues::default();
    let draft = parse_draft_fields(object, &mut issues);
    let url = object.get("url").and_then(|value| {
        let Some(text) = value.as_str() else {
            issues.expected("url", "string", Some(value));
            return None;
        };
        let text = text.trim_matches(is_whitespace);
        if reqwest::Url::parse(text).is_err() {
            issues.add("url", "Invalid URL", false);
        }
        string_limit(text, 2_000, "url", &mut issues);
        Some(text)
    });
    let item_id = object
        .get("itemId")
        .and_then(|value| uuid(value, "itemId", &mut issues));
    let event = object
        .get("event")
        .and_then(|value| test_event(value, &mut issues));
    issues.strict(object, &["boards", "order", "url", "itemId", "event"], "");
    let item = match (url, item_id) {
        (Some(url), None) => Some(ItemKey::Url(url)),
        (None, Some(id)) => Some(ItemKey::Id(id)),
        _ => None,
    };
    if !issues.blocked && item.is_none() {
        issues.add("", "Send either a url or an itemId.", false);
    }
    if let Some(item) = item.filter(|_| issues.messages.is_empty()) {
        Ok(Test { draft, item, event })
    } else {
        Err(issues.messages.join("; "))
    }
}

fn test_event(value: &Value, issues: &mut Issues) -> Option<Value> {
    let Some(event) = value.as_object() else {
        issues.expected("event", "object", Some(value));
        return None;
    };
    let kind = enum_string(
        event.get("type"),
        &EVENTS[..EVENTS.len() - 1],
        "event.type",
        issues,
    );
    let reason = event.get("reason").and_then(|value| {
        enum_string(
            Some(value),
            &["completed", "canceled"],
            "event.reason",
            issues,
        )
    });
    let labels = event
        .get("labels")
        .and_then(|value| test_change(value, "event.labels", issues));
    let assignees = event
        .get("assignees")
        .and_then(|value| test_change(value, "event.assignees", issues));
    let trust = optional_bool(
        event,
        "pullRequestTrusted",
        "event.pullRequestTrusted",
        issues,
    );
    issues.strict(
        event,
        &[
            "type",
            "reason",
            "labels",
            "assignees",
            "pullRequestTrusted",
        ],
        "event",
    );
    let mut parsed = Map::new();
    parsed.insert("type".into(), Value::from(kind?));
    for (key, value) in [
        ("reason", reason.map(Value::from)),
        ("labels", labels),
        ("assignees", assignees),
        ("pullRequestTrusted", trust.map(Value::from)),
    ] {
        if let Some(value) = value {
            parsed.insert(key.into(), value);
        }
    }
    Some(Value::Object(parsed))
}

fn test_change(value: &Value, path: &str, issues: &mut Issues) -> Option<Value> {
    let Some(change) = value.as_object() else {
        issues.expected(path, "object", Some(value));
        return None;
    };
    let mut parsed = Map::new();
    for side in ["added", "removed"] {
        let items = match change.get(side) {
            None => Vec::new(),
            Some(value) => {
                let path = format!("{path}.{side}");
                let Some(items) = value.as_array() else {
                    issues.expected(&path, "array", Some(value));
                    continue;
                };
                for (index, item) in items.iter().enumerate() {
                    let path = format!("{path}.{index}");
                    match item.as_str() {
                        None => issues.expected(&path, "string", Some(item)),
                        Some("") => issues.add(
                            &path,
                            "Too small: expected string to have >=1 characters",
                            false,
                        ),
                        Some(text) => string_limit(text, 500, &path, issues),
                    }
                }
                array_limit(items, &path, 100, issues);
                items.clone()
            }
        };
        parsed.insert(side.into(), Value::Array(items));
    }
    issues.strict(change, &["added", "removed"], path);
    Some(Value::Object(parsed))
}
