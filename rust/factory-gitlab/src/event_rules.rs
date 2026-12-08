//! Port of `@mastra/factory`'s `rules/event-rules.js`: the pure decision shaping.
//!
//! Pinned source: `dist/rules/event-rules.js` (283 lines). The storage flows that call into
//! these helpers live in `event_rules_storage.rs`.
//!
//! Divergence: a handler is synchronous here. A JS handler may return a promise; Rust callers
//! resolve async work before building a handler.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use mastra_contracts::factory_contract_events::{
    close_reason, is_pull_request_card, is_pull_request_event, is_update_event,
};
use serde_json::{Map, Value, json};

/// A rule handler. `None`, or a `null` value, is "no decision" and leaves the default in force.
pub type Handler = Arc<dyn Fn(&Value) -> Option<Value> + Send + Sync>;

/// One event's rule: `Off` is the JS `null` that switches the default off.
#[derive(Clone)]
pub enum EventRule {
    Off,
    On(Handler),
}

/// An event-keyed rule table. A missing key is the JS `undefined` (absent).
pub type EventRules = HashMap<String, EventRule>;

/// An integration's rules plus the events the deployment set explicitly on them.
#[derive(Clone, Default)]
pub struct RuleSet {
    rules: EventRules,
    explicit: HashSet<String>,
}

impl RuleSet {
    pub fn new(rules: EventRules) -> Self {
        Self {
            rules,
            explicit: HashSet::new(),
        }
    }

    /// Replaces the explicit set with the events whose rule was set (a handler or `off`).
    pub fn record_explicit_overrides(&mut self, overrides: &[(&str, Option<EventRule>)]) {
        self.explicit = overrides
            .iter()
            .filter(|(_, rule)| rule.is_some())
            .map(|(event, _)| (*event).to_owned())
            .collect();
    }

    /// Whether the deployment set this event explicitly on the integration's rules.
    pub fn has_explicit_override(&self, event: &str) -> bool {
        self.explicit.contains(event)
    }

    /// The handler answering one event: an explicit one as set, else the card's board rule
    /// composed over the integration default.
    pub fn select_event_rule(&self, board: &EventRules, event: &str) -> Option<EventRule> {
        let base = self.rules.get(event).cloned();
        if self.has_explicit_override(event) {
            return base;
        }
        compose_event_rule(board.get(event).cloned(), base)
    }

    /// Whether the deployment answers the event itself, so intake routes stay out of it.
    pub fn deployment_owns_event(&self, board: &EventRules, event: &str) -> bool {
        self.has_explicit_override(event) || matches!(board.get(event), Some(EventRule::Off))
    }
}

/// Runs a board rule ahead of the integration default. A board handler with no decision leaves
/// the default in force; `Off` on the board switches it off.
pub fn compose_event_rule(board: Option<EventRule>, base: Option<EventRule>) -> Option<EventRule> {
    match (board, base) {
        (Some(EventRule::Off), _) => Some(EventRule::Off),
        (None, base) => base,
        (Some(EventRule::On(board)), Some(EventRule::On(base))) => {
            Some(EventRule::On(compose_handlers(board, base)))
        }
        (Some(EventRule::On(board)), _) => Some(EventRule::On(board)),
    }
}

fn compose_handlers(board: Handler, base: Handler) -> Handler {
    Arc::new(move |context: &Value| {
        board(context)
            .filter(|decision| !decision.is_null())
            .or_else(|| base(context))
    })
}

fn event_type_of(value: &Value) -> &str {
    value.get("type").and_then(Value::as_str).unwrap_or("")
}

/// Whether a decision carries a work item's status event (a close, a reopen), the events the
/// card's routes must order by their last word. Pull request and update events are excluded.
pub fn is_status_event_decision(decision: &Value) -> bool {
    if !matches!(
        decision.get("type").and_then(Value::as_str),
        Some("routeEvent" | "transition")
    ) {
        return false;
    }
    decision.get("event").is_some_and(|event| {
        let kind = event_type_of(event);
        !is_pull_request_event(kind) && !is_update_event(kind)
    })
}

/// A pull or merge request's own card on a board with no pull request loop. Factory doesn't
/// review it there. A missing or `null` flow has no review loop.
pub fn unreviewed_pull_request_card(item: Option<&Value>, flow: Option<&Value>) -> bool {
    let Some(item) = item.filter(|item| !item.is_null()) else {
        return false;
    };
    is_pull_request_card(item)
        && flow
            .and_then(|flow| flow.get("pullRequestReview"))
            .is_none()
}

/// The decision handing an event to the card's routes, as JS `routeEvent`.
pub fn route_event(ingress_id: &str, event: Value) -> Value {
    json!({
        "type": "routeEvent",
        "idempotencyKey": format!("{ingress_id}:event-route"),
        "event": event,
    })
}

/// The decision for a label or assignee change. A change the card's own session made is held
/// until its run ends (`fromCardSession`).
pub fn card_update_decision(ingress_id: &str, event: Value, from_card_session: bool) -> Value {
    let mut decision = route_event(ingress_id, event);
    if from_card_session && let Some(map) = decision.as_object_mut() {
        map.insert("fromCardSession".into(), json!(true));
    }
    decision
}

/// A merge or close on a board with no pull request loop: routed only, and only while the card
/// is not terminal. `None` on a terminal card.
pub fn routed_only(terminal: bool, ingress_id: &str, event: &str) -> Option<Value> {
    (!terminal).then(|| route_event(ingress_id, json!({ "type": event })))
}

/// Merges the fields of a move into a transition decision, then sets its event.
fn transition_with(mv: &Value, event: Value) -> Value {
    let mut out = Map::new();
    out.insert("type".into(), json!("transition"));
    if let Some(fields) = mv.as_object() {
        out.extend(fields.iter().map(|(k, v)| (k.clone(), v.clone())));
    }
    out.insert("event".into(), event);
    Value::Object(out)
}

/// A default close handler's answer: the board's `sourceClosed` move, carrying the close event.
pub fn closed_by_routes(canceled: bool, mv: &Value) -> Value {
    transition_with(
        mv,
        json!({"type": "work_item.closed", "reason": close_reason(canceled)}),
    )
}

/// A default pull request handler's answer: the move it decided on, tagged with the event.
pub fn pull_request_move_by_routes(event: &str, mv: &Value) -> Value {
    transition_with(mv, json!({ "type": event }))
}

/// Tags a transition or route decision carrying a pull request event with the author's trust
/// (`pullRequestTrusted`) and the actor's (`actorTrusted`). Other decisions pass unchanged.
pub fn with_pull_request_trust(entry: Value, trusted: bool, actor_trusted: bool) -> Value {
    let Value::Object(mut map) = entry else {
        return entry;
    };
    if !matches!(
        map.get("type").and_then(Value::as_str),
        Some("transition" | "routeEvent")
    ) {
        return Value::Object(map);
    }
    if let Some(Value::Object(event)) = map.get_mut("event")
        && is_pull_request_event(event.get("type").and_then(Value::as_str).unwrap_or(""))
    {
        event.insert("pullRequestTrusted".into(), json!(trusted));
        event.insert("actorTrusted".into(), json!(actor_trusted));
    }
    Value::Object(map)
}

/// Drops the event tag from a transition, so a stock close move wrapped by a deployment handler
/// is not handed to the project's intake routes.
pub fn without_route_event(entry: Value) -> Value {
    match entry {
        Value::Object(mut map)
            if map.get("type").and_then(Value::as_str) == Some("transition")
                && map.contains_key("event") =>
        {
            map.remove("event");
            Value::Object(map)
        }
        other => other,
    }
}
