use serde_json::{Map, Value, json};
use std::borrow::Cow;

pub const SUPPORTED_EVENTS: &[&str] = &[
    "issues",
    "issue_comment",
    "pull_request",
    "pull_request_review",
    "pull_request_review_comment",
    "push",
];

pub const AUTHOR_GATED_KINDS: &[&str] = &[
    "issue-comment-created",
    "review-comment-created",
    "review-approved",
    "review-changes-requested",
    "review-submitted",
    "review-dismissed",
];

pub const AUTHORIZED_PERMISSIONS: &[&str] = &["admin", "maintain", "write"];

pub const LEASE_METHODS: &[&str] = &[
    "acquireLease",
    "getLeaseOwner",
    "releaseLease",
    "renewLease",
    "transferLease",
];

const ISSUE_INGESTED_ACTIONS: &[&str] = &[
    "opened",
    "reopened",
    "edited",
    "labeled",
    "unlabeled",
    "assigned",
    "unassigned",
];

const PULL_REQUEST_ACTIONS: &[&str] = &["opened", "synchronize", "review_requested", "reopened"];

const LABEL_FAMILY_ACTIONS: &[&str] = &["labeled", "unlabeled", "assigned", "unassigned"];

#[derive(Debug, PartialEq)]
pub struct ParsedEvent<'a> {
    pub event: &'a str,
    pub delivery_id: &'a Value,
    pub payload: &'a Map<String, Value>,
}

pub fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn js_string(value: Option<&Value>) -> Cow<'_, str> {
    match value {
        None => Cow::Borrowed("undefined"),
        Some(Value::Null) => Cow::Borrowed("null"),
        Some(Value::Bool(b)) => Cow::Borrowed(if *b { "true" } else { "false" }),
        Some(Value::Number(n)) => Cow::Owned(n.to_string()),
        Some(Value::String(s)) => Cow::Borrowed(s),
        Some(Value::Array(items)) => Cow::Owned(
            items
                .iter()
                .map(|item| match item {
                    Value::Null => String::new(),
                    other => js_string(Some(other)).into_owned(),
                })
                .collect::<Vec<_>>()
                .join(","),
        ),
        Some(Value::Object(_)) => Cow::Borrowed("[object Object]"),
    }
}

pub fn parse_event(event: &Value) -> Option<ParsedEvent<'_>> {
    let fields = event.as_object()?;
    if !fields.get("id").is_some_and(js_truthy) {
        return None;
    }
    let delivery_id = fields.get("deliveryId").filter(|v| js_truthy(v))?;
    let event_type = fields.get("event")?.as_str()?;
    if !SUPPORTED_EVENTS.contains(&event_type) {
        return None;
    }
    let payload = fields.get("payload")?.as_object()?;
    Some(ParsedEvent {
        event: event_type,
        delivery_id,
        payload,
    })
}

pub fn is_factory_ingested_event(event: &str, payload: &Map<String, Value>) -> bool {
    let action = payload.get("action");
    let strict_in = |set: &[&str]| {
        action
            .and_then(Value::as_str)
            .is_some_and(|a| set.contains(&a))
    };
    let string_in = |set: &[&str]| {
        let text = js_string(action);
        set.contains(&&*text)
    };
    match event {
        "issues" => strict_in(&["closed"]) || string_in(ISSUE_INGESTED_ACTIONS),
        "pull_request" => {
            strict_in(&["closed"])
                || strict_in(PULL_REQUEST_ACTIONS)
                || string_in(LABEL_FAMILY_ACTIONS)
        }
        "pull_request_review" => strict_in(&["submitted", "edited"]),
        "issue_comment" => {
            strict_in(&["created"]) || (strict_in(&["edited"]) && issue_is_pull_request(payload))
        }
        "push" => true,
        _ => false,
    }
}

fn issue_is_pull_request(payload: &Map<String, Value>) -> bool {
    payload
        .get("issue")
        .and_then(Value::as_object)
        .and_then(|issue| issue.get("pull_request"))
        .is_some_and(js_truthy)
}

pub fn normalize_settings(value: Option<&Value>) -> Value {
    let repositories = value
        .filter(|v| v.get("version").and_then(Value::as_f64) == Some(1.0))
        .and_then(|v| v.get("repositories"))
        .and_then(spread_repositories)
        .unwrap_or_default();
    let mut settings = Map::new();
    settings.insert("version".into(), json!(1));
    settings.insert("repositories".into(), Value::Object(repositories));
    Value::Object(settings)
}

fn spread_repositories(repositories: &Value) -> Option<Map<String, Value>> {
    match repositories {
        Value::Object(map) => Some(map.clone()),
        Value::Array(items) => Some(
            items
                .iter()
                .enumerate()
                .map(|(index, item)| (index.to_string(), item.clone()))
                .collect(),
        ),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy)]
pub enum LeaseGetter<'a> {
    NotAFunction,
    Function { returns: Option<&'a Value> },
}

#[derive(Debug, Clone, Copy)]
pub struct PubsubSurface<'a> {
    pub get_lease_provider: LeaseGetter<'a>,
    pub function_members: &'a [&'a str],
}

#[derive(Debug, PartialEq)]
pub enum LeaseProvider<'a> {
    Pubsub,
    Returned(&'a Value),
    Noop,
}

pub fn is_lease_provider(function_members: &[&str]) -> bool {
    LEASE_METHODS.iter().all(|m| function_members.contains(m))
}

pub fn get_lease_provider<'a>(pubsub: &PubsubSurface<'a>) -> LeaseProvider<'a> {
    match pubsub.get_lease_provider {
        LeaseGetter::Function {
            returns: Some(value),
        } if !value.is_null() => LeaseProvider::Returned(value),
        LeaseGetter::Function { .. } => LeaseProvider::Noop,
        LeaseGetter::NotAFunction if is_lease_provider(pubsub.function_members) => {
            LeaseProvider::Pubsub
        }
        LeaseGetter::NotAFunction => LeaseProvider::Noop,
    }
}
