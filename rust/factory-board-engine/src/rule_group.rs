//! The rule engine of `@mastra/factory`'s factory-contract: `explainRuleGroup`,
//! `evaluateRuleGroup` and `testsField`. A group is the stored JSON object
//! `{operator, conditions}`; a member with `conditions` is a nested group, any other member is a
//! leaf condition `{field, operator, value}`.

use serde_json::{Map, Value};

use crate::board::RuleEvaluator;

/// Whether `facts` satisfy `group`, and the leaf conditions that failed when they do not.
#[derive(Debug, Clone, PartialEq)]
pub struct Explanation {
    pub matched: bool,
    pub failed: Vec<Value>,
}

/// The stored rule evaluator: verdicts come from the shipped factory-contract semantics.
pub struct JsRuleEvaluator;

impl RuleEvaluator for JsRuleEvaluator {
    fn matches(&self, group: &Value, facts: &Map<String, Value>) -> bool {
        evaluate_rule_group(Some(group), facts)
    }
}

/// `evaluateRuleGroup(group, facts)`: an absent or null group matches everything.
pub fn evaluate_rule_group(group: Option<&Value>, facts: &Map<String, Value>) -> bool {
    explain_rule_group(group, facts).matched
}

/// `explainRuleGroup(group, facts)`. A group is matched when all members match under `AND`,
/// and when any member matches under any other operator, as the shipped engine reads it.
pub fn explain_rule_group(group: Option<&Value>, facts: &Map<String, Value>) -> Explanation {
    let Some(group) = group.filter(|group| !group.is_null()) else {
        return Explanation {
            matched: true,
            failed: Vec::new(),
        };
    };
    let members = group
        .get("conditions")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let results: Vec<Explanation> = members
        .iter()
        .map(|member| {
            if is_group(member) {
                explain_rule_group(Some(member), facts)
            } else if evaluate_condition(member, facts) {
                Explanation {
                    matched: true,
                    failed: Vec::new(),
                }
            } else {
                Explanation {
                    matched: false,
                    failed: vec![failed_condition(member, facts)],
                }
            }
        })
        .collect();
    let matched = if group.get("operator").and_then(Value::as_str) == Some("AND") {
        results.iter().all(|result| result.matched)
    } else {
        results.iter().any(|result| result.matched)
    };
    let failed = if matched {
        Vec::new()
    } else {
        results
            .into_iter()
            .flat_map(|result| result.failed)
            .collect()
    };
    Explanation { matched, failed }
}

/// `testsField(group, field)`: whether any leaf of `group` names `field`.
pub fn tests_field(group: Option<&Value>, field: &str) -> bool {
    group.is_some_and(|group| {
        group
            .get("conditions")
            .and_then(Value::as_array)
            .is_some_and(|members| {
                members.iter().any(|member| {
                    if is_group(member) {
                        tests_field(Some(member), field)
                    } else {
                        member.get("field").and_then(Value::as_str) == Some(field)
                    }
                })
            })
    })
}

fn is_group(member: &Value) -> bool {
    member.get("conditions").is_some()
}

/// `currentField`: a stored condition naming a renamed field reads the new name.
fn current_field(field: &str) -> &str {
    if field == "author.trusted" {
        "item.trusted"
    } else {
        field
    }
}

fn fact<'a>(member: &Value, facts: &'a Map<String, Value>) -> Option<&'a Value> {
    member
        .get("field")
        .and_then(Value::as_str)
        .and_then(|field| facts.get(current_field(field)))
}

/// The failed leaf, as stored, with the fact it read (`null` when absent).
fn failed_condition(member: &Value, facts: &Map<String, Value>) -> Value {
    let mut failure = member.as_object().cloned().unwrap_or_default();
    failure.insert(
        "actual".into(),
        fact(member, facts).cloned().unwrap_or(Value::Null),
    );
    Value::Object(failure)
}

/// `evaluateCondition`. An unknown operator matches nothing, as the shipped switch does.
fn evaluate_condition(member: &Value, facts: &Map<String, Value>) -> bool {
    let actual = fact(member, facts);
    let present = actual.is_some_and(|value| match value {
        Value::Null => false,
        Value::Array(values) => !values.is_empty(),
        _ => true,
    });
    let expected = member.get("value");
    match member.get("operator").and_then(Value::as_str) {
        Some("exists") => present,
        Some("not_exists") => !present,
        Some("equals") => present && matches(actual, expected),
        Some("not_equals") => !present || !matches(actual, expected),
        Some("contains") => present && contains(actual, expected),
        Some("not_contains") => !present || !contains(actual, expected),
        Some("in") => {
            present
                && expected
                    .and_then(Value::as_array)
                    .is_some_and(|candidates| {
                        candidates
                            .iter()
                            .any(|candidate| matches(actual, Some(candidate)))
                    })
        }
        Some("not_in") => {
            !present
                || expected.and_then(Value::as_array).is_none_or(|candidates| {
                    !candidates
                        .iter()
                        .any(|candidate| matches(actual, Some(candidate)))
                })
        }
        Some("greater_than") => compare(actual, expected, |a, b| a > b),
        Some("less_than") => compare(actual, expected, |a, b| a < b),
        Some("greater_than_or_equal") => compare(actual, expected, |a, b| a >= b),
        Some("less_than_or_equal") => compare(actual, expected, |a, b| a <= b),
        _ => false,
    }
}

/// `matches(actual, expected)`: a list fact is matched by one of its members.
fn matches(actual: Option<&Value>, expected: Option<&Value>) -> bool {
    match actual {
        Some(Value::Array(members)) => members.iter().any(|entry| same(Some(entry), expected)),
        _ => same(actual, expected),
    }
}

/// `same(left, right)`: strings compare trimmed and case-insensitively, numbers by value, and
/// every other pair by strict identity of the JSON value. An absent side never matches.
fn same(left: Option<&Value>, right: Option<&Value>) -> bool {
    let (Some(left), Some(right)) = (left, right) else {
        return false;
    };
    match (left, right) {
        (Value::String(a), Value::String(b)) => {
            js_trim(a).to_lowercase() == js_trim(b).to_lowercase()
        }
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        (Value::Array(_) | Value::Object(_), _) | (_, Value::Array(_) | Value::Object(_)) => false,
        _ => left == right,
    }
}

/// `contains(actual, expected)`: list membership, or a case-insensitive substring of a string.
fn contains(actual: Option<&Value>, expected: Option<&Value>) -> bool {
    match actual {
        Some(Value::Array(members)) => members.iter().any(|entry| same(Some(entry), expected)),
        Some(Value::String(actual)) => match expected {
            Some(Value::String(expected)) => {
                actual.to_lowercase().contains(&expected.to_lowercase())
            }
            _ => false,
        },
        _ => false,
    }
}

fn compare(
    actual: Option<&Value>,
    expected: Option<&Value>,
    test: impl Fn(f64, f64) -> bool,
) -> bool {
    match (
        actual.and_then(Value::as_f64),
        expected.and_then(Value::as_f64),
    ) {
        (Some(actual), Some(expected)) => test(actual, expected),
        _ => false,
    }
}

/// JavaScript `String.prototype.trim`: strips the WhiteSpace and LineTerminator code points.
fn js_trim(value: &str) -> &str {
    value.trim_matches(|character: char| {
        matches!(character,
            '\u{0009}'..='\u{000d}' | '\u{0020}' | '\u{00a0}' | '\u{1680}'
            | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}'
            | '\u{205f}' | '\u{3000}' | '\u{feff}'
        )
    })
}

/// The rule evaluator backed by the factory-contract semantics.
#[derive(Debug, Clone, Copy, Default)]
pub struct FactRules;

impl RuleEvaluator for FactRules {
    fn matches(&self, group: &Value, facts: &Map<String, Value>) -> bool {
        evaluate_rule_group(Some(group), facts)
    }
}
