use serde_json::{Map, Value};

use crate::board::RuleEvaluator;

const RENAMED_FIELDS: &[(&str, &str)] = &[("author.trusted", "item.trusted")];

#[derive(Debug, Clone, Copy, Default)]
pub struct FactRules;

impl RuleEvaluator for FactRules {
    fn matches(&self, group: &Value, facts: &Map<String, Value>) -> bool {
        group
            .as_object()
            .is_some_and(|group| evaluate_group(group, facts))
    }
}

fn current_field(field: &str) -> &str {
    RENAMED_FIELDS
        .iter()
        .find(|(old, _)| *old == field)
        .map_or(field, |(_, new)| new)
}

fn present(value: &Value) -> bool {
    !(value.is_null() || value.as_array().is_some_and(Vec::is_empty))
}

fn same(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::String(a), Value::String(b)) => a.trim().to_lowercase() == b.trim().to_lowercase(),
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Null, Value::Null) => true,
        _ => false,
    }
}

fn matches(actual: &Value, expected: Option<&Value>) -> bool {
    let Some(expected) = expected else {
        return false;
    };
    match actual {
        Value::Array(entries) => entries.iter().any(|entry| same(entry, expected)),
        _ => same(actual, expected),
    }
}

fn contains(actual: &Value, expected: Option<&Value>) -> bool {
    match (actual, expected) {
        (Value::Array(entries), Some(expected)) => {
            entries.iter().any(|entry| same(entry, expected))
        }
        (Value::String(actual), Some(Value::String(expected))) => {
            actual.to_lowercase().contains(&expected.to_lowercase())
        }
        _ => false,
    }
}

fn in_list(actual: &Value, expected: Option<&Value>) -> bool {
    expected
        .and_then(Value::as_array)
        .is_some_and(|candidates| {
            candidates
                .iter()
                .any(|candidate| matches(actual, Some(candidate)))
        })
}

fn compare(actual: &Value, expected: Option<&Value>, test: fn(f64, f64) -> bool) -> bool {
    match (actual.as_f64(), expected.and_then(Value::as_f64)) {
        (Some(actual), Some(expected)) => test(actual, expected),
        _ => false,
    }
}

fn evaluate_condition(condition: &Map<String, Value>, facts: &Map<String, Value>) -> bool {
    let actual = condition
        .get("field")
        .and_then(Value::as_str)
        .and_then(|field| facts.get(current_field(field)))
        .filter(|value| present(value));
    let expected = condition.get("value");
    let operator = condition.get("operator").and_then(Value::as_str);
    match operator {
        Some("exists") => actual.is_some(),
        Some("not_exists") => actual.is_none(),
        Some("equals") => actual.is_some_and(|a| matches(a, expected)),
        Some("not_equals") => actual.is_none_or(|a| !matches(a, expected)),
        Some("contains") => actual.is_some_and(|a| contains(a, expected)),
        Some("not_contains") => actual.is_none_or(|a| !contains(a, expected)),
        Some("in") => actual.is_some_and(|a| in_list(a, expected)),
        Some("not_in") => actual.is_none_or(|a| !in_list(a, expected)),
        Some("greater_than") => actual.is_some_and(|a| compare(a, expected, |x, y| x > y)),
        Some("less_than") => actual.is_some_and(|a| compare(a, expected, |x, y| x < y)),
        Some("greater_than_or_equal") => {
            actual.is_some_and(|a| compare(a, expected, |x, y| x >= y))
        }
        Some("less_than_or_equal") => actual.is_some_and(|a| compare(a, expected, |x, y| x <= y)),
        _ => false,
    }
}

fn evaluate_group(group: &Map<String, Value>, facts: &Map<String, Value>) -> bool {
    let Some(members) = group.get("conditions").and_then(Value::as_array) else {
        return false;
    };
    let member_matches = |member: &Value| match member.as_object() {
        Some(member) if member.contains_key("conditions") => evaluate_group(member, facts),
        Some(member) => evaluate_condition(member, facts),
        None => false,
    };
    if group.get("operator").and_then(Value::as_str) == Some("AND") {
        members.iter().all(member_matches)
    } else {
        members.iter().any(member_matches)
    }
}
