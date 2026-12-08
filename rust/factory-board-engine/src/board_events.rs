//! Board event decisions (`@mastra/factory` factory-contract): how a card's labels, assignees and
//! trust are folded from events, which events move a card, and which route definitions are
//! rejected. Every function here is pure; the only inputs are the event and route facts.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};
use std::collections::HashSet;

/// Labels Factory sets and clears itself; changing them is bookkeeping and never a change.
const FACTORY_MANAGED_LABELS: [&str; 2] = ["status: needs approval", "status: auto-triaged"];

/// Events whose label or assignee changes are reported as update events.
const UPDATE_EVENTS: [&str; 2] = ["work_item.updated", "pull_request.updated"];

/// Activity on a card: it notifies the card's session and never moves the card.
const ACTIVITY_EVENTS: [&str; 2] = ["work_item.commented", "work_item.edited"];

/// The event a stored route may still name to file new cards on the legacy path.
const LEGACY_ARRIVAL_EVENT: &str = "work_item.created";

/// Every event a route's `on` may name: the status events, then the legacy arrival event.
const ROUTE_EVENTS: [&str; 12] = [
    "work_item.opened",
    "work_item.reopened",
    "work_item.updated",
    "work_item.closed",
    "pull_request.opened",
    "pull_request.reopened",
    "pull_request.updated",
    "pull_request.synchronized",
    "pull_request.review_requested",
    "pull_request.merged",
    "pull_request.closed",
    LEGACY_ARRIVAL_EVENT,
];

/// Facts a route's `when` can test about what changed; only update events carry them.
const CHANGE_RULE_FIELDS: [&str; 4] = [
    "event.labels.added",
    "event.labels.removed",
    "event.assignees.added",
    "event.assignees.removed",
];

/// Facts a route's `when` can test about the event.
const EVENT_RULE_FIELDS: [&str; 6] = [
    "event.type",
    "event.reason",
    "event.labels.added",
    "event.labels.removed",
    "event.assignees.added",
    "event.assignees.removed",
];

/// Facts about the card an event would move; a new item has no card yet.
const CARD_MOVE_RULE_FIELDS: [&str; 1] = ["card.phase"];

/// The key a pull request's untrusted-author list is stored under in card metadata.
pub const UNTRUSTED_PULL_REQUESTS_KEY: &str = "untrustedPullRequests";

/// A set of added and removed names. Lists keep the spelling the event reported.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub added: Vec<String>,
    pub removed: Vec<String>,
}

/// An update event: a label or assignee change on a work item or pull request.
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

/// The event a route's `when` reads facts from.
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

/// One level of a route's `when` condition tree. A leaf names a `field`; a group nests conditions.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum RuleCondition {
    Group(RuleGroup),
    Field { field: String },
}

/// A route's `when` group, whose conditions may nest further groups.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RuleGroup {
    pub conditions: Vec<RuleCondition>,
}

/// The kind of new card a route files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArrivalKind {
    Issue,
    PullRequest,
}

impl ArrivalKind {
    /// The kind's name as a route's `source.kind` condition spells it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Issue => "issue",
            Self::PullRequest => "pull_request",
        }
    }
}

/// Reads a JSON value that is present, `null` included. A field the JSON omits stays `None` through
/// `#[serde(default)]`, so `null` and absence are distinct, as they are in the original's `!== void 0`.
pub(crate) fn present_value<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Value>, D::Error> {
    Value::deserialize(deserializer).map(Some)
}

/// `Number.prototype.toString` for a finite number. JSON numbers are read as `f64`, as the
/// original's `JSON.parse` does, so integers past 2^53 lose precision the same way.
pub(crate) fn js_number(value: f64) -> String {
    if value == 0.0 {
        return "0".to_owned();
    }
    ryu_js::Buffer::new().format_finite(value).to_owned()
}

/// The string a JavaScript template literal renders for a JSON value: `null`, booleans, numbers,
/// strings as they are, arrays joined by commas (a `null` element renders as nothing), and any
/// object as `[object Object]`.
pub fn js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => number
            .as_f64()
            .map_or_else(|| number.to_string(), js_number),
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .map(|item| {
                if item.is_null() {
                    String::new()
                } else {
                    js_string(item)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

/// A work item's source as the helpers read it. Every field is any JSON value the provider or
/// store sent; `None` is a field the JSON omitted, and a `null` counts as absent where the original
/// uses `??`.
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

/// Whether a card's author is trusted: a write-access author, or Factory's own pull request.
pub fn author_trusted(metadata: Option<&Map<String, Value>>) -> bool {
    let flag = |key: &str| metadata.and_then(|m| m.get(key)) == Some(&Value::Bool(true));
    flag("authorTrusted") || flag("factoryAuthored")
}

/// The `<provider>:<externalId>` key a pull request source is listed under, rendered as the
/// original's template literal does; a source without an external id renders `undefined`.
pub fn pull_request_trust_key(source: &PullRequestSource) -> String {
    let external_id = source
        .external_id
        .as_ref()
        .map_or_else(|| "undefined".to_owned(), js_string);
    let provider = source
        .provider
        .as_ref()
        .map_or_else(|| "undefined".to_owned(), js_string);
    format!("{provider}:{external_id}")
}

/// Whether a pull request attached to the card was opened by a trusted author.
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

/// The close reason for a provider's closed-state fact.
pub fn close_reason(canceled: bool) -> &'static str {
    if canceled { "canceled" } else { "completed" }
}

/// Whether an event may move a card that is, or isn't, finished.
pub fn event_moves_card(kind: &str, finished: bool) -> bool {
    match kind {
        "work_item.reopened" => finished,
        "work_item.closed" | "pull_request.merged" | "pull_request.closed" => !finished,
        _ => true,
    }
}

/// The kinds of new card a route files: issues on `work_item.opened`, pull requests on
/// `pull_request.opened` (unless it moves cards only), and both on `work_item.created`.
pub fn arrival_kinds(on: &[String], pull_request_opened_moves_only: bool) -> Vec<ArrivalKind> {
    let has = |event: &str| on.iter().any(|name| name == event);
    let mut kinds = Vec::new();
    if has("work_item.opened") || has(LEGACY_ARRIVAL_EVENT) {
        kinds.push(ArrivalKind::Issue);
    }
    if (has("pull_request.opened") && !pull_request_opened_moves_only) || has(LEGACY_ARRIVAL_EVENT)
    {
        kinds.push(ArrivalKind::PullRequest);
    }
    kinds
}

/// Folds several changes, oldest first, into the net change: a name added then removed (or
/// removed then added back) cancels out.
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
            Some(pos) if net[pos].side != side => {
                net.remove(pos);
            }
            Some(pos) => net[pos].name = name.to_string(),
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

/// The change between two lists, compared case-insensitively, keeping each list's own spelling.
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

fn is_update_event(kind: &str) -> bool {
    UPDATE_EVENTS.contains(&kind)
}

/// The update event for a change of labels and assignees, or `None` when nothing changed. Changes
/// to only Factory-managed labels produce no event.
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

/// One update event standing for several, oldest first, or `None` when they cancel out or the
/// first is not an update event.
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

/// The facts a route's `when` reads from an event, keyed by the names the rules use.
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

fn is_route_event(name: &str) -> bool {
    ROUTE_EVENTS.contains(&name)
}

fn only_files_new_cards(event: &str) -> bool {
    event == "work_item.opened" || event == LEGACY_ARRIVAL_EVENT
}

fn names_field(group: &RuleGroup, fields: &[&str]) -> bool {
    group.conditions.iter().any(|condition| match condition {
        RuleCondition::Group(nested) => names_field(nested, fields),
        RuleCondition::Field { field } => fields.contains(&field.as_str()),
    })
}

/// Why a route's `on` and `when` can't be saved together, or `None`. Each route event is named
/// once, activity is refused, and each fact is paired with an event that carries it.
pub fn route_events_problem(on: &[String], when: Option<&RuleGroup>) -> Option<String> {
    if on.is_empty() {
        return Some("`on` must name at least one event.".into());
    }
    let distinct: HashSet<&String> = on.iter().collect();
    if distinct.len() != on.len() {
        return Some("`on` may name each event only once.".into());
    }
    for event in on {
        if ACTIVITY_EVENTS.contains(&event.as_str()) {
            return Some(format!(
                "\"{event}\" is activity, not a status change: it notifies the card's session and can't move a card, so a route can't name it."
            ));
        }
        if !is_route_event(event) {
            return Some(format!(
                "\"{event}\" is not a board event; use one of {}.",
                ROUTE_EVENTS.join(", ")
            ));
        }
    }
    let only_new_cards = on.iter().all(|e| only_files_new_cards(e));
    if let Some(when) = when {
        if only_new_cards && names_field(when, &EVENT_RULE_FIELDS) {
            return Some("`event.*` filters only apply to routes that handle an event besides work_item.opened and work_item.created.".into());
        }
        if only_new_cards && names_field(when, &CARD_MOVE_RULE_FIELDS) {
            return Some("`card.phase` only applies to routes that move an existing card: a new item has no card yet.".into());
        }
        let handles_update = on.iter().any(|e| is_update_event(e));
        if !handles_update && names_field(when, &CHANGE_RULE_FIELDS) {
            return Some("What changed (`event.labels.*`, `event.assignees.*`) only applies to routes that handle work_item.updated or pull_request.updated.".into());
        }
        let handles_closed = on.iter().any(|e| e == "work_item.closed");
        if !handles_closed && names_field(when, &["event.reason"]) {
            return Some("`event.reason` only applies to routes that handle work_item.closed: no other event carries a reason.".into());
        }
    }
    None
}
