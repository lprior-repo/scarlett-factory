use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RuleGroup {
    pub operator: String,
    pub conditions: Vec<RuleMember>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum RuleMember {
    Group(RuleGroup),
    Leaf(Condition),
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Condition {
    pub field: String,
    pub operator: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FailedCondition {
    #[serde(flatten)]
    pub condition: Condition,
    pub actual: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Explanation {
    pub matched: bool,
    pub failed: Vec<FailedCondition>,
}

const RENAMED_FIELDS: &[(&str, &str)] = &[("author.trusted", "item.trusted")];

static NULL: Value = Value::Null;

fn current_field(field: &str) -> &str {
    RENAMED_FIELDS
        .iter()
        .find(|(old, _)| *old == field)
        .map_or(field, |(_, new)| new)
}

fn actual_of<'a>(facts: &'a Map<String, Value>, field: &str) -> &'a Value {
    facts.get(current_field(field)).unwrap_or(&NULL)
}

fn present(actual: &Value) -> bool {
    match actual {
        Value::Null => false,
        Value::Array(items) => !items.is_empty(),
        _ => true,
    }
}

fn same(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::String(a), Value::String(b)) => a.trim().to_lowercase() == b.trim().to_lowercase(),
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (Value::Array(_) | Value::Object(_), _) | (_, Value::Array(_) | Value::Object(_)) => false,
        (a, b) => a == b,
    }
}

fn matches(actual: &Value, expected: &Value) -> bool {
    match actual {
        Value::Array(items) => items.iter().any(|entry| same(entry, expected)),
        _ => same(actual, expected),
    }
}

fn contains(actual: &Value, expected: &Value) -> bool {
    match (actual, expected) {
        (Value::Array(items), _) => items.iter().any(|entry| same(entry, expected)),
        (Value::String(a), Value::String(b)) => a.to_lowercase().contains(&b.to_lowercase()),
        _ => false,
    }
}

fn ordered(actual: &Value, expected: Option<&Value>, test: fn(f64, f64) -> bool) -> bool {
    match (actual.as_f64(), expected.and_then(Value::as_f64)) {
        (Some(a), Some(b)) => test(a, b),
        _ => false,
    }
}

fn evaluate_condition(condition: &Condition, facts: &Map<String, Value>) -> bool {
    let actual = actual_of(facts, &condition.field);
    let there = present(actual);
    let expected = condition.value.as_ref();
    let hit = |test: fn(&Value, &Value) -> bool| expected.is_some_and(|e| test(actual, e));
    match condition.operator.as_str() {
        "exists" => there,
        "not_exists" => !there,
        "equals" => there && hit(matches),
        "not_equals" => !there || !hit(matches),
        "contains" => there && hit(contains),
        "not_contains" => !there || !hit(contains),
        "in" => there && list_hits(expected, actual),
        "not_in" => {
            !there || !matches!(expected, Some(Value::Array(_))) || !list_hits(expected, actual)
        }
        "greater_than" => ordered(actual, expected, |a, b| a > b),
        "less_than" => ordered(actual, expected, |a, b| a < b),
        "greater_than_or_equal" => ordered(actual, expected, |a, b| a >= b),
        "less_than_or_equal" => ordered(actual, expected, |a, b| a <= b),
        _ => false,
    }
}

fn list_hits(expected: Option<&Value>, actual: &Value) -> bool {
    match expected {
        Some(Value::Array(candidates)) => candidates.iter().any(|c| matches(actual, c)),
        _ => false,
    }
}

pub fn explain_rule_group(group: Option<&RuleGroup>, facts: &Map<String, Value>) -> Explanation {
    let Some(group) = group else {
        return Explanation {
            matched: true,
            failed: Vec::new(),
        };
    };
    let results: Vec<Explanation> = group
        .conditions
        .iter()
        .map(|member| match member {
            RuleMember::Group(nested) => explain_rule_group(Some(nested), facts),
            RuleMember::Leaf(condition) if evaluate_condition(condition, facts) => Explanation {
                matched: true,
                failed: Vec::new(),
            },
            RuleMember::Leaf(condition) => Explanation {
                matched: false,
                failed: vec![FailedCondition {
                    condition: condition.clone(),
                    actual: actual_of(facts, &condition.field).clone(),
                }],
            },
        })
        .collect();
    let matched = if group.operator == "AND" {
        results.iter().all(|r| r.matched)
    } else {
        results.iter().any(|r| r.matched)
    };
    let failed = if matched {
        Vec::new()
    } else {
        results.into_iter().flat_map(|r| r.failed).collect()
    };
    Explanation { matched, failed }
}

pub fn evaluate_rule_group(group: Option<&RuleGroup>, facts: &Map<String, Value>) -> bool {
    explain_rule_group(group, facts).matched
}

pub fn tests_field(group: Option<&RuleGroup>, field: &str) -> bool {
    group.is_some_and(|group| {
        group.conditions.iter().any(|member| match member {
            RuleMember::Leaf(condition) => condition.field == field,
            RuleMember::Group(nested) => tests_field(Some(nested), field),
        })
    })
}
