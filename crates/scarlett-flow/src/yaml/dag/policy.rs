use crate::expr::{self, Expr};
use super::{Dag, Error, Fields, MAX_GRAPH_NODES, Source, Value};
use std::collections::BTreeSet;
use std::fmt::Write;

pub(super) const MAX_RETRY_ATTEMPTS: u64 = 100;
pub(super) const MAX_HANDLER_STEPS: usize = 64;

const FAILED: &str = "status == 'failure' || status == 'timed_out'";
const SUCCEEDED: &str =
    "status == 'success' || status == 'partial_success' || status == 'skipped'";
const FORBIDDEN_MESSAGE: &str = "handler steps cannot declare needs, on_error, finish, ask, together, choose, for_each, splice, retry or timeout";
const FORBIDDEN_IN_HANDLER: [&str; 10] = [
    "needs", "on_error", "finish", "ask", "together", "choose", "for_each", "splice", "retry", "timeout",
];

pub(super) struct Policy {
    pub handler: Option<Vec<Value>>,
}

pub(super) fn action_step(fields: &Fields) -> bool {
    fields.contains_key("run")
        || fields
            .get("step")
            .and_then(Value::as_str)
            .is_some_and(|kind| kind != "noop")
}

pub(super) fn reject_unsupported(fields: &Fields) -> Result<(), &'static str> {
    let declared = ["retry", "timeout", "on_error"]
        .iter()
        .any(|key| fields.contains_key(*key));
    if declared && !action_step(fields) {
        return Err("retry, timeout and on_error apply only to run or engine steps, not to noop, set, finish, ask or bare steps");
    }
    Ok(())
}

pub(super) fn take(fields: &mut Fields) -> Result<Policy, &'static str> {
    if let Some(retry) = fields.get("retry") {
        let attempts = retry.get("attempts").and_then(Value::as_u64);
        if attempts.is_some_and(|attempts| attempts > MAX_RETRY_ATTEMPTS) {
            return Err("retry.attempts exceeds the supported maximum of 100");
        }
    }
    if let Some(timeout) = fields.remove("timeout") {
        if fields.contains_key("budget") {
            return Err("timeout cannot be combined with budget");
        }
        let mut budget = Fields::new();
        budget.insert("timeout".into(), timeout);
        fields.insert("budget".into(), Value::Object(budget));
    }
    let Some(handler) = fields.remove("on_error") else {
        return Ok(Policy { handler: None });
    };
    let Value::Array(steps) = handler else {
        return Err("on_error must be a list of steps");
    };
    if steps.is_empty() || steps.len() > MAX_HANDLER_STEPS {
        return Err("on_error must hold 1..64 steps");
    }
    fields.insert("tolerates_failure".into(), Value::Bool(true));
    Ok(Policy {
        handler: Some(steps),
    })
}

pub(super) fn guarded(fields: &Fields) -> bool {
    fallible(fields) && (!tolerated(fields) || has_handler(fields))
}

pub(super) fn guarded_for(dag: &super::Dag, fields: &Fields) -> bool {
    if fields.contains_key("run") || fields.get("step").and_then(Value::as_str) != Some("noop") {
        return fallible(fields) && (!tolerated(fields) || has_handler(fields));
    }
    let Some(Value::String(config)) = fields.get("config") else {
        return false;
    };
    let Some(inner) = config.strip_prefix("${{ ").and_then(|s| s.strip_suffix(" }}")) else {
        return false;
    };
    fallible_expr(dag, inner, &mut Default::default()) && (!tolerated(fields) || has_handler(fields))
}

fn fallible_expr(dag: &super::Dag, expr: &str, seen: &mut std::collections::BTreeSet<String>) -> bool {
    if expr.contains('/') || expr.contains('%') {
        return true;
    }
    let mut parts: Vec<&str> = Vec::new();
    let mut depth = 0;
    let mut start = 0;
    for (i, ch) in expr.chars().enumerate() {
        match ch {
            '(' => depth += 1,
            ')' => depth -= 1,
            '+' | '-' | '*' | '/' | '%' if depth == 0 && i > 0 => {
                parts.push(&expr[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&expr[start..]);
    parts.iter().any(|part| {
        let part = part.trim().trim_matches(|c| c == '(' || c == ')');
        if part.parse::<f64>().is_ok() {
            return false;
        }
        if part.starts_with('$') || part.starts_with("nodes.") {
            let producer = if part.starts_with("nodes.") {
                part.strip_prefix("nodes.").and_then(|s| s.split('.').next()).unwrap_or("").to_owned()
            } else {
                dag.outputs.get(part.trim_start_matches('$')).cloned().unwrap_or_default()
            };
            if seen.insert(producer.clone()) {
                if let Some(Value::Object(node)) = dag.nodes.get(&producer) {
                    if let Some(Value::String(cfg)) = node.get("config") {
                        if let Some(inner) = cfg.strip_prefix("${{ ").and_then(|s| s.strip_suffix(" }}")) {
                            return !numeric_expr(dag, inner, seen);
                        }
                    }
                }
            }
            return true;
        }
        true
    })
}

fn numeric_expr(dag: &super::Dag, expr: &str, seen: &mut std::collections::BTreeSet<String>) -> bool {
    let expr = expr.trim();
    if expr.parse::<f64>().is_ok() {
        return true;
    }
    if expr.contains('/') || expr.contains('%') {
        return false;
    }
    let mut parts: Vec<&str> = Vec::new();
    let mut depth = 0;
    let mut start = 0;
    for (i, ch) in expr.chars().enumerate() {
        match ch {
            '(' => depth += 1,
            ')' => depth -= 1,
            '+' | '*' | '-' if depth == 0 && i > 0 => {
                parts.push(&expr[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&expr[start..]);
    parts.iter().all(|part| {
        let part = part.trim().trim_matches(|c| c == '(' || c == ')');
        part.parse::<f64>().is_ok() || (part.starts_with('$') || part.starts_with("nodes.")) && {
            let producer = if part.starts_with("nodes.") {
                part.strip_prefix("nodes.").and_then(|s| s.split('.').next()).unwrap_or("").to_owned()
            } else {
                dag.outputs.get(part.trim_start_matches('$')).cloned().unwrap_or_default()
            };
            if seen.insert(producer.clone()) {
                if let Some(Value::Object(node)) = dag.nodes.get(&producer) {
                    if let Some(Value::String(cfg)) = node.get("config") {
                        if let Some(inner) = cfg.strip_prefix("${{ ").and_then(|s| s.strip_suffix(" }}")) {
                            return numeric_expr(dag, inner, seen);
                        }
                    }
                }
                return false;
            }
            true
        }
    })
}

fn has_handler(fields: &Fields) -> bool {
    fields
        .get("parallel")
        .and_then(Value::as_array)
        .and_then(|routes| routes.first())
        .is_some_and(|route| route.get("map").is_some())
}

fn tolerated(fields: &Fields) -> bool {
    fields.get("tolerates_failure").and_then(Value::as_bool) == Some(true)
}

pub(super) fn fallible(fields: &Fields) -> bool {
    if fields.contains_key("run") {
        return true;
    }
    match fields.get("step").and_then(Value::as_str) {
        Some("noop") => fields.get("config").is_some_and(computes),
        Some(_) => true,
        None => false,
    }
}

fn constant(source: &str) -> bool {
    let Ok(parsed) = expr::parse(source) else {
        return false;
    };
    let mut pending: Vec<&Expr> = Vec::new();
    pending.push(&parsed);
    while let Some(current) = pending.pop() {
        match current {
            Expr::Literal(_) => {}
            Expr::List(items) => pending.extend(items),
            Expr::Object(entries) => pending.extend(entries.iter().map(|(_, value)| value)),
            _ => return false,
        }
    }
    true
}

fn computes(config: &Value) -> bool {
    let mut pending: Vec<&Value> = Vec::new();
    pending.push(config);
    let mut visits = 0usize;
    while let Some(current) = pending.pop() {
        visits += 1;
        if visits > MAX_GRAPH_NODES * 64 {
            return true;
        }
        match current {
            Value::String(text) if text.contains("${{") && !constant(text) => return true,
            Value::Array(values) => pending.extend(values),
            Value::Object(entries) => pending.extend(entries.values()),
            Value::String(_) | Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
    }
    false
}

pub(super) fn success_route(target: &str) -> Value {
    let mut arm = Fields::new();
    arm.insert("to".into(), Value::from(target));
    arm.insert("when".into(), Value::from(SUCCEEDED));
    Value::Object(arm)
}

pub(super) fn attach(
    dag: &mut Dag,
    at: &mut Source,
    steps: Vec<Value>,
    path: &str,
) -> Result<(), Error> {
    let room = MAX_GRAPH_NODES.saturating_sub(dag.nodes.len());
    if steps.len() > room {
        return Err(at.error(path, "too many expanded steps"));
    }
    let Some(owner) = dag.previous.pop() else {
        return Err(at.error(path, "on_error owner is missing"));
    };
    let mut handler_ids: BTreeSet<String> = BTreeSet::new();
    for (index, step) in steps.into_iter().enumerate() {
        let mut location = std::mem::take(&mut dag.scratch);
        location.clear();
        write!(location, "{path}/on_error/{index}").map_err(|_| at.error(path, "path too long"))?;
        let Value::Object(mut fields) = step else {
            return Err(at.error(&location, "expected a step mapping"));
        };
        if FORBIDDEN_IN_HANDLER
            .iter()
            .any(|key| fields.contains_key(*key))
        {
            return Err(at.error(&location, FORBIDDEN_MESSAGE));
        }
        if index == 0 {
            fields.insert("needs".into(), Value::from([owner.as_str()]));
        }
        if let Some(id) = fields.get("id").and_then(Value::as_str) {
            handler_ids.insert(id.into());
        }
        let added = dag.add(at, Value::Object(fields), &location);
        dag.scratch = location;
        added?;
    }
    let parent = dag
        .nodes
        .get_mut(owner.as_str())
        .and_then(Value::as_object_mut)
        .ok_or_else(|| at.error(path, "on_error owner is missing"))?;
    let edge = parent
        .get_mut("parallel")
        .and_then(Value::as_array_mut)
        .and_then(|routes| routes.first_mut())
        .ok_or_else(|| at.error(path, "invalid route"))?;
    if let Value::String(target) = edge {
        let mut arm = Fields::new();
        arm.insert("to".into(), Value::from(target.as_str()));
        *edge = Value::Object(arm);
    }
    let Value::Object(arm) = edge else {
        return Err(at.error(path, "invalid route"));
    };
    arm.insert("when".into(), Value::from(FAILED));
    arm.insert("map".into(), Value::from("outcome"));
    dag.outputs
        .retain(|_, producer| !handler_ids.contains(producer));
    let tail = dag.previous.pop();
    dag.previous.clear();
    dag.previous.push(owner);
    dag.previous.extend(tail);
    dag.rejoin = true;
    Ok(())
}
