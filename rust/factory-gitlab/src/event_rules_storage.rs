//! Port of the storage flows in `@mastra/factory`'s `rules/event-rules.js`: routing an event to
//! a card's routes, committing a label or assignee change, and diffing an observed item.
//!
//! The storage backend is the consumer's; it implements [`RuleStorage`].
//! `Date.parse` is factory-decisions' V8 port (`js_date`), so timestamps match JS's grammar.

use std::fmt::Display;

use factory_decisions::js_date::parse_js_date;
use mastra_contracts::factory_contract_events::{
    event_moves_card, list_change, update_event_facts,
};
use serde_json::{Map, Value, json};

use crate::event_rules::{card_update_decision, is_status_event_decision, route_event};

const CARD_SYNC_USER_ID: &str = "factory-rule-dispatcher";
const OBSERVED_ITEM_KEY: &str = "observedItem";
const QUEUED_STATUSES: [&str; 3] = ["pending", "retry", "leased"];
const MAX_ATTEMPTS: usize = 3;

/// What a rule-evaluation commit reported.
pub enum RuleCommit {
    Committed,
    Replayed,
    Missing,
    /// The revision moved; reload the card and try again.
    Retry,
}

/// The storage operations the flows call. Requests are the JS object shapes, as JSON.
pub trait RuleStorage: Sync {
    type Error: Display + Send;

    fn commit_rule_evaluation(
        &self,
        request: Value,
    ) -> impl Future<Output = Result<RuleCommit, Self::Error>> + Send;

    fn sync_card(&self, request: Value) -> impl Future<Output = Result<(), Self::Error>> + Send;

    fn get(
        &self,
        org_id: &str,
        id: &str,
    ) -> impl Future<Output = Result<Option<Value>, Self::Error>> + Send;

    fn list_deferred_decisions(
        &self,
        org_id: &str,
        factory_project_id: &str,
        filter: Value,
    ) -> impl Future<Output = Result<Vec<Value>, Self::Error>> + Send;

    /// Whether the error is the revision conflict a stale card sync reports.
    fn is_revision_conflict(&self, error: &Self::Error) -> bool;
}

/// The result of a commit flow, named as the JS returns it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Unchanged,
    Committed,
    Replayed,
    Ignored,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unchanged => "unchanged",
            Self::Committed => "committed",
            Self::Replayed => "replayed",
            Self::Ignored => "ignored",
        }
    }
}

fn str_field<'v>(value: &'v Value, key: &str) -> &'v str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

fn value_field(value: &Value, key: &str) -> Value {
    value.get(key).cloned().unwrap_or(Value::Null)
}

/// The card context the routing decision reads.
pub struct RouteContext<'a> {
    pub item: Option<&'a Value>,
    pub board_event: Option<&'a Value>,
    pub ingress_id: &'a str,
    pub terminal: bool,
}

/// Hands an event to the card's routes when no rule decided it, as JS `routeEventDecision`.
/// Only an existing card is moved; new cards are placed when filed.
pub async fn route_event_decision<S: RuleStorage>(
    storage: &S,
    context: &RouteContext<'_>,
    org_id: &str,
    factory_project_id: &str,
) -> Result<Option<Value>, S::Error> {
    let (Some(item), Some(event)) = (context.item, context.board_event) else {
        return Ok(None);
    };
    let kind = str_field(event, "type");
    if kind == "work_item.opened" {
        return Ok(None);
    }
    let decision = route_event(context.ingress_id, event.clone());
    if event_moves_card(kind, context.terminal) {
        return Ok(Some(decision));
    }
    let filter = json!({
        "workItemId": value_field(item, "id"),
        "statuses": QUEUED_STATUSES,
    });
    let records = storage
        .list_deferred_decisions(org_id, factory_project_id, filter)
        .await?;
    let any_status = records
        .iter()
        .any(|record| record.get("decision").is_some_and(is_status_event_decision));
    Ok(any_status.then_some(decision))
}

/// A label or assignee change to commit on a card, as JS `commitCardUpdate`'s input.
pub struct CardUpdate<'a> {
    pub org_id: &'a str,
    pub factory_project_id: &'a str,
    pub item: &'a Value,
    pub ingress: &'a Value,
    pub event: Option<Value>,
    pub from_card_session: bool,
    pub actor: &'a Value,
    /// The commit time (RFC 3339); `None` uses the clock.
    pub now: Option<String>,
}

/// Commits a card update's routed decision, retrying on a stale revision (JS `commitCardUpdate`).
pub async fn commit_card_update<S: RuleStorage>(
    storage: &S,
    update: CardUpdate<'_>,
    clock: &str,
) -> Result<Outcome, S::Error> {
    let Some(event) = update.event.filter(|event| !event.is_null()) else {
        return Ok(Outcome::Unchanged);
    };
    let identity = str_field(update.ingress, "identity");
    let decision = card_update_decision(identity, event, update.from_card_session);
    let item_id = value_field(update.item, "id");
    let mut revision = value_field(update.item, "revision");
    let now = update.now.as_deref().unwrap_or(clock);
    for _ in 0..MAX_ATTEMPTS {
        let request = json!({
            "orgId": update.org_id,
            "factoryProjectId": update.factory_project_id,
            "workItemId": item_id,
            "ingress": update.ingress,
            "expectedRevision": revision,
            "actor": update.actor,
            "outcome": { "status": "accepted" },
            "decisions": [decision.clone()],
            "causalChain": [],
            "now": now,
        });
        match storage.commit_rule_evaluation(request).await? {
            RuleCommit::Committed => return Ok(Outcome::Committed),
            RuleCommit::Replayed => return Ok(Outcome::Replayed),
            RuleCommit::Missing => return Ok(Outcome::Ignored),
            RuleCommit::Retry => {}
        }
        let Some(current) = storage
            .get(update.org_id, item_id.as_str().unwrap_or(""))
            .await?
        else {
            return Ok(Outcome::Ignored);
        };
        revision = value_field(&current, "revision");
    }
    Ok(Outcome::Ignored)
}

/// A polled provider's observed labels and assignees for a card, as JS `commitObservedChange`'s
/// input.
pub struct ObservedChange<'a> {
    pub org_id: &'a str,
    pub factory_project_id: &'a str,
    pub item: &'a Value,
    pub ingress_id: &'a str,
    pub labels: Vec<String>,
    pub assignee: Option<String>,
    pub metadata: Value,
    pub observed_at: String,
    pub actor: &'a Value,
    pub clock: &'a str,
}

/// The last sighting a card recorded, as JS `observedItem`.
struct Seen {
    labels: Vec<String>,
    assignees: Vec<String>,
    observed_at: Option<i64>,
}

fn names(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn parse_millis(text: &str) -> Option<i64> {
    parse_js_date(text)
}

/// JS `item.metadata?.observedItem ?? item.workItem.metadata?.observedItem`: a `null` top-level
/// value falls through, as `??` does for `null` and `undefined`.
fn observed_item(item: &Value) -> Option<Seen> {
    let top = item
        .get("metadata")
        .and_then(|m| m.get(OBSERVED_ITEM_KEY))
        .filter(|v| !v.is_null());
    let value = top.or_else(|| {
        item.get("workItem")
            .and_then(|w| w.get("metadata"))
            .and_then(|m| m.get(OBSERVED_ITEM_KEY))
    })?;
    if !(value.is_object() || value.is_array()) {
        return None;
    }
    Some(Seen {
        labels: names(value.get("labels")),
        assignees: names(value.get("assignees")),
        observed_at: value
            .get("observedAt")
            .and_then(Value::as_str)
            .and_then(parse_millis),
    })
}

/// Whether a sighting is older than the recorded one, or the recorded one again.
fn is_stale_or_repeat(
    seen: &Seen,
    observed_at: Option<i64>,
    change: &ObservedChange<'_>,
    assignees: &[String],
) -> bool {
    match (seen.observed_at, observed_at) {
        (Some(prev), Some(now)) if now < prev => true,
        (Some(prev), Some(now)) if now == prev => {
            seen.labels == change.labels && seen.assignees == assignees
        }
        _ => false,
    }
}

fn observed_metadata(change: &ObservedChange<'_>, assignees: &[String]) -> Value {
    let mut out: Map<String, Value> = change.metadata.as_object().cloned().unwrap_or_default();
    out.insert("labels".into(), json!(change.labels));
    out.insert("assignees".into(), json!(assignees));
    match &change.assignee {
        Some(name) => out.insert("assignee".into(), json!(name)),
        None => out.insert("assignee".into(), Value::Null),
    };
    out.insert(
        OBSERVED_ITEM_KEY.into(),
        json!({
            "labels": change.labels,
            "assignees": assignees,
            "observedAt": change.observed_at,
        }),
    );
    Value::Object(out)
}

/// Diffs an observed item against its last sighting, as JS `commitObservedChange`. The first
/// sighting only records; a change is routed as `work_item.updated`, or synced as metadata when
/// the diff yields no update.
pub async fn commit_observed_change<S: RuleStorage>(
    storage: &S,
    change: ObservedChange<'_>,
) -> Result<Outcome, S::Error> {
    let assignees: Vec<String> = change.assignee.iter().cloned().collect();
    let observed_at = parse_millis(&change.observed_at);
    let mut item = change.item.clone();
    for _ in 0..MAX_ATTEMPTS {
        let seen = observed_item(&item);
        if let Some(seen) = &seen
            && is_stale_or_repeat(seen, observed_at, &change, &assignees)
        {
            return Ok(Outcome::Unchanged);
        }
        let event = seen.as_ref().and_then(|seen| {
            update_event_facts(
                "work_item.updated",
                list_change(&seen.labels, &change.labels),
                list_change(&seen.assignees, &assignees),
            )
        });
        let done = match event {
            None => sync_observed(storage, &change, &item, &assignees).await?,
            Some(event) => {
                commit_observed_event(storage, &change, &item, event, &assignees).await?
            }
        };
        if let Some(outcome) = done {
            return Ok(outcome);
        }
        let Some(current) = storage.get(change.org_id, str_field(&item, "id")).await? else {
            return Ok(Outcome::Ignored);
        };
        item = current;
    }
    Ok(Outcome::Ignored)
}

/// Syncs the observed metadata onto the card. `None` is a revision conflict: reload and retry.
async fn sync_observed<S: RuleStorage>(
    storage: &S,
    change: &ObservedChange<'_>,
    item: &Value,
    assignees: &[String],
) -> Result<Option<Outcome>, S::Error> {
    let request = json!({
        "orgId": change.org_id,
        "id": value_field(item, "id"),
        "userId": CARD_SYNC_USER_ID,
        "patch": { "metadata": observed_metadata(change, assignees) },
        "expectedRevision": value_field(item, "revision"),
    });
    match storage.sync_card(request).await {
        Ok(()) => Ok(Some(Outcome::Unchanged)),
        Err(error) if storage.is_revision_conflict(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Commits the observed change as a routed `work_item.updated` event, with its metadata.
async fn commit_observed_event<S: RuleStorage>(
    storage: &S,
    change: &ObservedChange<'_>,
    item: &Value,
    event: Value,
    assignees: &[String],
) -> Result<Option<Outcome>, S::Error> {
    let identity = format!("{}:update", change.ingress_id);
    let request = json!({
        "orgId": change.org_id,
        "factoryProjectId": change.factory_project_id,
        "workItemId": value_field(item, "id"),
        "ingress": { "identity": identity },
        "expectedRevision": value_field(item, "revision"),
        "actor": change.actor,
        "outcome": { "status": "accepted" },
        "decisions": [card_update_decision(&identity, event, false)],
        "causalChain": [],
        "now": change.clock,
        "cardMetadata": {
            "userId": CARD_SYNC_USER_ID,
            "metadata": observed_metadata(change, assignees),
        },
    });
    Ok(match storage.commit_rule_evaluation(request).await? {
        RuleCommit::Committed => Some(Outcome::Committed),
        RuleCommit::Replayed => Some(Outcome::Replayed),
        RuleCommit::Missing => Some(Outcome::Ignored),
        RuleCommit::Retry => None,
    })
}
