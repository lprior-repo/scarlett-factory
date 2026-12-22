use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use scarlett_core::contracts::factory_contract_events::{
    close_reason, is_pull_request_card, is_pull_request_event, is_update_event,
};
use serde_json::{Map, Value, json};

pub type Handler = Arc<dyn Fn(&Value) -> Option<Value> + Send + Sync>;

#[derive(Clone)]
pub enum EventRule {
    Off,
    On(Handler),
}

pub type EventRules = HashMap<String, EventRule>;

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

    pub fn record_explicit_overrides(&mut self, overrides: &[(&str, Option<EventRule>)]) {
        self.explicit = overrides
            .iter()
            .filter(|(_, rule)| rule.is_some())
            .map(|(event, _)| (*event).to_owned())
            .collect();
    }

    pub fn has_explicit_override(&self, event: &str) -> bool {
        self.explicit.contains(event)
    }

    pub fn select_event_rule(&self, board: &EventRules, event: &str) -> Option<EventRule> {
        let base = self.rules.get(event).cloned();
        if self.has_explicit_override(event) {
            return base;
        }
        compose_event_rule(board.get(event).cloned(), base)
    }

    pub fn deployment_owns_event(&self, board: &EventRules, event: &str) -> bool {
        self.has_explicit_override(event) || matches!(board.get(event), Some(EventRule::Off))
    }
}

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

pub fn unreviewed_pull_request_card(item: Option<&Value>, flow: Option<&Value>) -> bool {
    let Some(item) = item.filter(|item| !item.is_null()) else {
        return false;
    };
    is_pull_request_card(item)
        && flow
            .and_then(|flow| flow.get("pullRequestReview"))
            .is_none()
}

pub fn route_event(ingress_id: &str, event: Value) -> Value {
    json!({
        "type": "routeEvent",
        "idempotencyKey": format!("{ingress_id}:event-route"),
        "event": event,
    })
}

pub fn card_update_decision(ingress_id: &str, event: Value, from_card_session: bool) -> Value {
    let mut decision = route_event(ingress_id, event);
    if from_card_session && let Some(map) = decision.as_object_mut() {
        map.insert("fromCardSession".into(), json!(true));
    }
    decision
}

pub fn routed_only(terminal: bool, ingress_id: &str, event: &str) -> Option<Value> {
    (!terminal).then(|| route_event(ingress_id, json!({ "type": event })))
}

fn transition_with(mv: &Value, event: Value) -> Value {
    let mut out = Map::new();
    out.insert("type".into(), json!("transition"));
    if let Some(fields) = mv.as_object() {
        out.extend(fields.iter().map(|(k, v)| (k.clone(), v.clone())));
    }
    out.insert("event".into(), event);
    Value::Object(out)
}

pub fn closed_by_routes(canceled: bool, mv: &Value) -> Value {
    transition_with(
        mv,
        json!({"type": "work_item.closed", "reason": close_reason(canceled)}),
    )
}

pub fn pull_request_move_by_routes(event: &str, mv: &Value) -> Value {
    transition_with(mv, json!({ "type": event }))
}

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
