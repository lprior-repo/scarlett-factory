use std::borrow::Cow;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use std::collections::HashSet;

use crate::contracts::factory_contract_events::is_update_event;

pub use crate::contracts::factory_contract_events::{close_reason, event_moves_card};

const FACTORY_MANAGED_LABELS: [&str; 2] = ["status: needs approval", "status: auto-triaged"];

const OLDER_ARRIVAL_EVENT: &str = "work_item.created";

pub const UNTRUSTED_PULL_REQUESTS_KEY: &str = "untrustedPullRequests";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub added: Vec<String>,
    pub removed: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateEvent {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<Change>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignees: Option<Change>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "present_value"
    )]
    pub pull_request: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_trusted: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_request_trusted: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteEvent {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub labels: Option<Change>,
    #[serde(default)]
    pub assignees: Option<Change>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum RuleCondition {
    Group(RuleGroup),
    Field { field: String },
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RuleGroup {
    pub conditions: Vec<RuleCondition>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArrivalKind {
    Issue,
    PullRequest,
}

impl ArrivalKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Issue => "issue",
            Self::PullRequest => "pull_request",
        }
    }
}

pub(crate) fn present_value<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Value>, D::Error> {
    Value::deserialize(deserializer).map(Some)
}

pub(crate) fn js_number(value: f64) -> String {
    if value == 0.0 {
        return "0".to_owned();
    }
    ryu_js::Buffer::new().format_finite(value).to_owned()
}

pub fn js_string<'a>(value: &'a Value) -> Cow<'a, str> {
    match value {
        Value::Null => Cow::Borrowed("null"),
        Value::Bool(flag) => Cow::Owned(flag.to_string()),
        Value::Number(number) => match number.as_f64() {
            Some(n) => Cow::Owned(js_number(n)),
            None => Cow::Owned(number.to_string()),
        },
        Value::String(text) => Cow::Borrowed(text),
        Value::Array(items) => {
            let mut joined = String::new();
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    joined.push(',');
                }
                if !item.is_null() {
                    joined.push_str(&js_string(item));
                }
            }
            Cow::Owned(joined)
        }
        Value::Object(_) => Cow::Borrowed("[object Object]"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestSource {
    #[serde(default, deserialize_with = "present_value")]
    pub source_type: Option<Value>,
    #[serde(default, deserialize_with = "present_value")]
    pub provider: Option<Value>,
    #[serde(default, deserialize_with = "present_value")]
    pub external_id: Option<Value>,
    #[serde(default, deserialize_with = "present_value")]
    pub state: Option<Value>,
    #[serde(default, deserialize_with = "present_value")]
    pub metadata: Option<Value>,
}

pub fn author_trusted(metadata: Option<&Map<String, Value>>) -> bool {
    let flag = |key: &str| metadata.and_then(|m| m.get(key)) == Some(&Value::Bool(true));
    flag("authorTrusted") || flag("factoryAuthored")
}

pub fn pull_request_trust_key(source: &PullRequestSource) -> String {
    let external_id = source
        .external_id
        .as_ref()
        .map_or_else(|| Cow::Borrowed("undefined"), js_string);
    let provider = source
        .provider
        .as_ref()
        .map_or_else(|| Cow::Borrowed("undefined"), js_string);
    format!("{provider}:{external_id}")
}

pub fn trusted_pull_request_source(
    metadata: Option<&Map<String, Value>>,
    source: &PullRequestSource,
) -> bool {
    let key = pull_request_trust_key(source);
    let listed = metadata
        .and_then(|m| m.get(UNTRUSTED_PULL_REQUESTS_KEY))
        .and_then(Value::as_array)
        .is_some_and(|list| {
            list.iter()
                .any(|entry| entry.as_str() == Some(key.as_str()))
        });
    !listed
}

pub fn arrival_kinds(on: &[String], pull_request_opened_moves_only: bool) -> Vec<ArrivalKind> {
    let has = |event: &str| on.iter().any(|name| name == event);
    let mut kinds = Vec::new();
    if has("work_item.opened") || has(OLDER_ARRIVAL_EVENT) {
        kinds.push(ArrivalKind::Issue);
    }
    if (has("pull_request.opened") && !pull_request_opened_moves_only) || has(OLDER_ARRIVAL_EVENT) {
        kinds.push(ArrivalKind::PullRequest);
    }
    kinds
}

pub fn combine_changes<'a>(changes: impl IntoIterator<Item = &'a Change>) -> Change {
    #[derive(PartialEq, Eq)]
    enum Side {
        Added,
        Removed,
    }
    struct Folded {
        key: String,
        name: String,
        side: Side,
    }
    let mut net: Vec<Folded> = Vec::new();
    let mut fold = |name: &str, side: Side| {
        let key = name.to_lowercase();
        match net.iter().position(|entry| entry.key == key) {
            Some(pos) if net.get(pos).is_some_and(|entry| entry.side != side) => {
                net.remove(pos);
            }
            Some(pos) => {
                if let Some(entry) = net.get_mut(pos) {
                    entry.name = name.to_string();
                }
            }
            None => net.push(Folded {
                key,
                name: name.to_string(),
                side,
            }),
        }
    };
    for change in changes {
        for name in &change.removed {
            fold(name, Side::Removed);
        }
        for name in &change.added {
            fold(name, Side::Added);
        }
    }
    let pick = |side: Side| {
        net.iter()
            .filter(|entry| entry.side == side)
            .map(|entry| entry.name.clone())
            .collect()
    };
    Change {
        added: pick(Side::Added),
        removed: pick(Side::Removed),
    }
}

pub fn list_change(before: &[String], after: &[String]) -> Change {
    let had: HashSet<String> = before.iter().map(|v| v.to_lowercase()).collect();
    let has: HashSet<String> = after.iter().map(|v| v.to_lowercase()).collect();
    Change {
        added: after
            .iter()
            .filter(|v| !had.contains(&v.to_lowercase()))
            .cloned()
            .collect(),
        removed: before
            .iter()
            .filter(|v| !has.contains(&v.to_lowercase()))
            .cloned()
            .collect(),
    }
}

fn changed(change: Option<&Change>) -> bool {
    change.is_some_and(|c| !c.added.is_empty() || !c.removed.is_empty())
}

fn without_managed_labels(change: Option<Change>) -> Option<Change> {
    change.map(|c| {
        let kept = |names: Vec<String>| {
            names
                .into_iter()
                .filter(|name| !FACTORY_MANAGED_LABELS.contains(&name.to_lowercase().as_str()))
                .collect()
        };
        Change {
            added: kept(c.added),
            removed: kept(c.removed),
        }
    })
}

pub fn update_event_facts(
    kind: &str,
    labels: Option<Change>,
    assignees: Option<Change>,
) -> Option<UpdateEvent> {
    let labels = without_managed_labels(labels);
    if !changed(labels.as_ref()) && !changed(assignees.as_ref()) {
        return None;
    }
    Some(UpdateEvent {
        kind: kind.to_string(),
        labels: labels.filter(|c| changed(Some(c))),
        assignees: assignees.filter(|c| changed(Some(c))),
        pull_request: None,
        actor_trusted: None,
        pull_request_trusted: None,
    })
}

pub fn combine_updates(events: &[UpdateEvent]) -> Option<UpdateEvent> {
    let first = events.first()?;
    if !is_update_event(&first.kind) {
        return None;
    }
    let labels = combine_changes(events.iter().filter_map(|e| e.labels.as_ref()));
    let assignees = combine_changes(events.iter().filter_map(|e| e.assignees.as_ref()));
    let mut combined = update_event_facts(&first.kind, Some(labels), Some(assignees))?;
    combined.pull_request = first.pull_request.clone();
    if events.iter().any(|e| e.actor_trusted.is_none()) {
        return Some(combined);
    }
    combined.actor_trusted = Some(events.iter().all(|e| e.actor_trusted == Some(true)));
    if events.iter().any(|e| e.pull_request_trusted.is_none()) {
        return Some(combined);
    }
    combined.pull_request_trusted =
        Some(events.iter().all(|e| e.pull_request_trusted == Some(true)));
    Some(combined)
}

pub fn event_rule_facts(event: &RouteEvent) -> Map<String, Value> {
    let mut facts = Map::new();
    facts.insert("event.type".into(), Value::String(event.kind.clone()));
    if let Some(reason) = &event.reason {
        facts.insert("event.reason".into(), Value::String(reason.clone()));
    }
    if let Some(labels) = &event.labels {
        facts.insert("event.labels.added".into(), serde_json::json!(labels.added));
        facts.insert(
            "event.labels.removed".into(),
            serde_json::json!(labels.removed),
        );
    }
    if let Some(assignees) = &event.assignees {
        facts.insert(
            "event.assignees.added".into(),
            serde_json::json!(assignees.added),
        );
        facts.insert(
            "event.assignees.removed".into(),
            serde_json::json!(assignees.removed),
        );
    }
    facts
}
