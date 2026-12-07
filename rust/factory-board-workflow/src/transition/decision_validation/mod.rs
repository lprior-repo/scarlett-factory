//! Port of `validateFactoryRuleDecision(s)` from `@mastra/factory` `rules/validation.js`.
//! Each decision shape is validated in the same order as the JavaScript, so the first failure
//! and its message match exactly.

mod fields;
mod js;
mod messages;
mod metadata;
mod patterns;
mod skill;
mod transition;
mod vocab;
mod work_item;

use std::fmt;

use serde_json::{Map, Value};

use fields::{Result, enum_value, fail, object};
use vocab::{MAX_CAUSAL_DEPTH, MAX_JSON_COLLECTION_SIZE, REJECTION_CODES};

/// A rejected decision; `message` is the exact `FactoryRuleValidationError` message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationFailure {
    pub message: String,
}

impl fmt::Display for ValidationFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ValidationFailure {}

/// `validateFactoryRuleDecision(value, causalDepth)`: returns the normalized decision.
pub fn validate_factory_rule_decision(value: &Value, causal_depth: u32) -> Result<Value> {
    if causal_depth > MAX_CAUSAL_DEPTH {
        return fail("Factory rule causal depth exceeded.");
    }
    let map = object(value, "Factory rule decision must be an object.")?;
    let Some(Value::String(kind)) = map.get("type") else {
        return fail("Factory rule decision type is required.");
    };
    match kind.as_str() {
        "reject" => reject(map),
        "transition" => transition::transition(map),
        "routeEvent" => transition::route_event(map),
        "signalActivity" => transition::signal_activity(map),
        "upsertLinkedWorkItem" => work_item::upsert_linked_work_item(map),
        "invokeSkill" => skill::invoke_skill(map),
        "sendMessage" => messages::send_message(map),
        "notify" => messages::notify(map),
        "dismissStaleReviews" => messages::dismiss_stale_reviews(map),
        _ => fail("Factory rule decision type is unsupported."),
    }
}

/// `validateFactoryRuleDecisions(values, causalDepth)`: rejects rejections and duplicate keys.
pub fn validate_factory_rule_decisions(values: &[Value], causal_depth: u32) -> Result<Vec<Value>> {
    if values.len() > MAX_JSON_COLLECTION_SIZE {
        return fail("Factory rule produced too many decisions.");
    }
    let mut decisions = Vec::with_capacity(values.len());
    for value in values {
        let decision = validate_factory_rule_decision(value, causal_depth)?;
        if decision.get("type").and_then(Value::as_str) == Some("reject") {
            return fail("A rejection cannot be persisted with commit decisions.");
        }
        decisions.push(decision);
    }
    let mut keys: Vec<&str> = decisions
        .iter()
        .filter_map(|d| d.get("idempotencyKey").and_then(Value::as_str))
        .collect();
    let total = keys.len();
    keys.sort_unstable();
    keys.dedup();
    if keys.len() != total {
        return fail("Factory decisions require unique idempotency keys.");
    }
    Ok(decisions)
}

fn reject(map: &Map<String, Value>) -> Result<Value> {
    fields::exact_keys(map, &["type", "code", "reason"], "Factory reject decision")?;
    let code = enum_value(map.get("code"), REJECTION_CODES, "Factory rejection code")?;
    let reason = fields::bounded(map.get("reason"), "Factory rejection reason", 512, None)?;
    let mut out = fields::with_type("reject");
    fields::put(&mut out, "code", code);
    fields::put(&mut out, "reason", reason);
    Ok(Value::Object(out))
}
