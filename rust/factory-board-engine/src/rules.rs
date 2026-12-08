//! Port of the rule evaluator in factory-contract (`dist/index.js:68`, `:141-211`):
//! `evaluateCondition`, `explainRuleGroup` and `evaluateRuleGroup`. A condition tests one card
//! fact; a group combines conditions and nested groups with `AND` or `OR`.
//!
//! Equality is JavaScript `===` over the normalised values: strings are trimmed (with
//! ECMAScript's whitespace set) and lowercased; numbers, booleans and `null` compare by value;
//! arrays and objects never compare equal, as two separately parsed values never do.

use serde_json::{Map, Value};

use crate::board::RuleEvaluator;

/// Fields renamed since conditions were first saved (`RENAMED_FIELDS`): a stored condition
/// naming the old field tests the new one.
pub fn current_field(field: &str) -> &str {
    match field {
        "author.trusted" => "item.trusted",
        other => other,
    }
}

/// `String.prototype.trim`: ECMAScript's WhiteSpace and LineTerminator, which differs from
/// Rust's `str::trim` (it keeps U+FEFF and drops U+0085).
fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| {
        matches!(
            c,
            '\u{9}'..='\u{d}'
                | ' '
                | '\u{a0}'
                | '\u{1680}'
                | '\u{2000}'..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
        )
    })
}

/// `normalize(left) === normalize(right)`. `None` is `undefined`, which only equals itself and
/// is never passed here as a fact.
fn same(left: &Value, right: Option<&Value>) -> bool {
    match (left, right) {
        (Value::String(left), Some(Value::String(right))) => {
            js_trim(left).to_lowercase() == js_trim(right).to_lowercase()
        }
        (Value::Number(left), Some(Value::Number(right))) => left.as_f64() == right.as_f64(),
        (Value::Bool(left), Some(Value::Bool(right))) => left == right,
        (Value::Null, Some(Value::Null)) => true,
        _ => false,
    }
}

/// `matches(actual, expected)`: a list fact is when one of its members is.
fn matches(actual: &Value, expected: Option<&Value>) -> bool {
    match actual {
        Value::Array(entries) => entries.iter().any(|entry| same(entry, expected)),
        _ => same(actual, expected),
    }
}

/// `contains(actual, expected)`: a list has a member equal to `expected`, or a string holds it
/// as a case-insensitive substring.
fn contains(actual: &Value, expected: Option<&Value>) -> bool {
    match (actual, expected) {
        (Value::Array(entries), _) => entries.iter().any(|entry| same(entry, expected)),
        (Value::String(actual), Some(Value::String(expected))) => {
            actual.to_lowercase().contains(&expected.to_lowercase())
        }
        _ => false,
    }
}

/// `compare(actual, expected, test)`: both sides must be numbers.
fn compare(actual: &Value, expected: Option<&Value>, test: fn(f64, f64) -> bool) -> bool {
    match (actual.as_f64(), expected.and_then(Value::as_f64)) {
        (Some(actual), Some(expected)) => test(actual, expected),
        _ => false,
    }
}

/// `actual` as a fact is present: not `undefined`, not `null`, and not an empty list.
fn present(actual: Option<&Value>) -> Option<&Value> {
    actual.filter(|value| match value {
        Value::Null => false,
        Value::Array(entries) => !entries.is_empty(),
        _ => true,
    })
}

/// `evaluateCondition(condition, facts)`. An unknown operator is falsy in the original, so it
/// fails.
pub fn evaluate_condition(condition: &Value, facts: &Map<String, Value>) -> bool {
    let field = condition
        .get("field")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let actual = facts.get(current_field(field));
    let present_value = present(actual);
    let expected = condition.get("value");
    let Some(operator) = condition.get("operator").and_then(Value::as_str) else {
        return false;
    };
    match operator {
        "exists" => present_value.is_some(),
        "not_exists" => present_value.is_none(),
        "equals" => present_value.is_some_and(|actual| matches(actual, expected)),
        "not_equals" => present_value.is_none_or(|actual| !matches(actual, expected)),
        "contains" => present_value.is_some_and(|actual| contains(actual, expected)),
        "not_contains" => present_value.is_none_or(|actual| !contains(actual, expected)),
        "in" => present_value.is_some_and(|actual| {
            expected
                .and_then(Value::as_array)
                .is_some_and(|candidates| {
                    candidates
                        .iter()
                        .any(|candidate| matches(actual, Some(candidate)))
                })
        }),
        "not_in" => present_value.is_none_or(|actual| {
            expected.and_then(Value::as_array).is_none_or(|candidates| {
                !candidates
                    .iter()
                    .any(|candidate| matches(actual, Some(candidate)))
            })
        }),
        "greater_than" => actual_number(actual, expected, |left, right| left > right),
        "less_than" => actual_number(actual, expected, |left, right| left < right),
        "greater_than_or_equal" => actual_number(actual, expected, |left, right| left >= right),
        "less_than_or_equal" => actual_number(actual, expected, |left, right| left <= right),
        _ => false,
    }
}

fn actual_number(
    actual: Option<&Value>,
    expected: Option<&Value>,
    test: fn(f64, f64) -> bool,
) -> bool {
    actual.is_some_and(|actual| compare(actual, expected, test))
}

/// The outcome of [`explain_rule_group`]: whether the facts satisfy the group, and the leaf
/// conditions that failed when they don't.
#[derive(Debug, Clone, PartialEq)]
pub struct Explanation {
    pub matched: bool,
    pub failed: Vec<Value>,
}

/// `explainRuleGroup(group, facts)`. A missing or `null` group matches everything. A group with
/// no `conditions` list cannot be evaluated: the original throws on it, and this port reads it
/// as unmatched.
pub fn explain_rule_group(group: Option<&Value>, facts: &Map<String, Value>) -> Explanation {
    let group = match group {
        None | Some(Value::Null) => {
            return Explanation {
                matched: true,
                failed: Vec::new(),
            };
        }
        Some(group) => group,
    };
    let Some(members) = group.get("conditions").and_then(Value::as_array) else {
        return Explanation {
            matched: false,
            failed: Vec::new(),
        };
    };
    let mut results = Vec::with_capacity(members.len());
    for member in members {
        results.push(if member.get("conditions").is_some() {
            explain_rule_group(Some(member), facts)
        } else if evaluate_condition(member, facts) {
            Explanation {
                matched: true,
                failed: Vec::new(),
            }
        } else {
            let field = member
                .get("field")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let mut failed = member.as_object().cloned().unwrap_or_default();
            failed.insert(
                "actual".to_owned(),
                facts
                    .get(current_field(field))
                    .cloned()
                    .unwrap_or(Value::Null),
            );
            Explanation {
                matched: false,
                failed: vec![Value::Object(failed)],
            }
        });
    }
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

/// `evaluateRuleGroup(group, facts)`: [`explain_rule_group`] without the reasons. Pure, so it
/// short-circuits where the original evaluates every member.
pub fn evaluate_rule_group(group: Option<&Value>, facts: &Map<String, Value>) -> bool {
    let group = match group {
        None | Some(Value::Null) => return true,
        Some(group) => group,
    };
    let Some(members) = group.get("conditions").and_then(Value::as_array) else {
        return false;
    };
    let member_matches = |member: &Value| {
        if member.get("conditions").is_some() {
            evaluate_rule_group(Some(member), facts)
        } else {
            evaluate_condition(member, facts)
        }
    };
    if group.get("operator").and_then(Value::as_str) == Some("AND") {
        members.iter().all(member_matches)
    } else {
        members.iter().any(member_matches)
    }
}

/// The production [`RuleEvaluator`]: the factory-contract rule evaluator over a card's facts.
#[derive(Debug, Clone, Copy, Default)]
pub struct ContractRules;

impl RuleEvaluator for ContractRules {
    fn matches(&self, group: &Value, facts: &Map<String, Value>) -> bool {
        evaluate_rule_group(Some(group), facts)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn facts(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap_or_default()
    }

    fn cond(field: &str, operator: &str, value: Option<Value>) -> Value {
        let mut object = json!({ "field": field, "operator": operator });
        if let Some(value) = value {
            object["value"] = value;
        }
        object
    }

    fn check(condition: Value, card: &Value) -> bool {
        evaluate_condition(&condition, &facts(card.clone()))
    }

    #[test]
    fn equals_is_case_insensitive_and_trims_strings() {
        let card = json!({ "item.title": " Fix Login " });
        assert!(check(
            cond("item.title", "equals", Some(json!("fix login"))),
            &card
        ));
        assert!(!check(
            cond("item.title", "equals", Some(json!("login"))),
            &card
        ));
    }

    #[test]
    fn trim_uses_javascript_whitespace_not_rust_whitespace() {
        let feff = json!({ "item.title": "\u{feff}x" });
        assert!(check(cond("item.title", "equals", Some(json!("x"))), &feff));
        let nel = json!({ "item.title": "\u{85}x" });
        assert!(!check(cond("item.title", "equals", Some(json!("x"))), &nel));
    }

    #[test]
    fn list_fact_matches_by_member_and_empty_list_is_missing() {
        let card = json!({ "item.labels": ["Auto", "ui"], "item.assignees": [] });
        assert!(check(
            cond("item.labels", "equals", Some(json!("auto"))),
            &card
        ));
        assert!(!check(
            cond("item.assignees", "equals", Some(json!("auto"))),
            &card
        ));
        assert!(check(
            cond("item.assignees", "not_equals", Some(json!("auto"))),
            &card
        ));
        assert!(check(cond("item.assignees", "not_exists", None), &card));
        assert!(!check(
            cond("item.labels", "exists", None),
            &json!({ "item.labels": [] })
        ));
    }

    #[test]
    fn null_and_missing_are_not_present_and_empty_string_is() {
        let card = json!({ "item.title": null, "item.body": "" });
        assert!(check(cond("item.title", "not_exists", None), &card));
        assert!(!check(cond("item.title", "exists", None), &card));
        assert!(check(cond("item.body", "exists", None), &card));
        assert!(check(
            cond("item.missing", "not_equals", Some(json!("x"))),
            &card
        ));
        assert!(!check(
            cond("item.missing", "equals", Some(json!(null))),
            &card
        ));
    }

    #[test]
    fn contains_is_substring_for_strings_and_membership_for_lists() {
        let card = json!({ "item.title": "Fix Login flow", "item.labels": ["bug"], "item.n": 3 });
        assert!(check(
            cond("item.title", "contains", Some(json!("LOGIN"))),
            &card
        ));
        assert!(check(
            cond("item.labels", "contains", Some(json!("BUG"))),
            &card
        ));
        assert!(!check(cond("item.n", "contains", Some(json!("3"))), &card));
        assert!(check(
            cond("item.missing", "not_contains", Some(json!("x"))),
            &card
        ));
        assert!(!check(
            cond("item.missing", "contains", Some(json!("x"))),
            &card
        ));
    }

    #[test]
    fn in_and_not_in_need_a_list_expected_value() {
        let card = json!({ "item.title": "A" });
        assert!(check(
            cond("item.title", "in", Some(json!(["a", "b"]))),
            &card
        ));
        assert!(!check(cond("item.title", "in", Some(json!("a"))), &card));
        assert!(check(cond("item.title", "not_in", Some(json!("a"))), &card));
        assert!(check(
            cond("item.missing", "not_in", Some(json!(["a"]))),
            &card
        ));
        assert!(!check(
            cond("item.missing", "in", Some(json!(["a"]))),
            &card
        ));
    }

    #[test]
    fn ordering_compares_only_numbers() {
        let card = json!({ "item.count": 3, "item.text": "3" });
        assert!(check(
            cond("item.count", "greater_than", Some(json!(2))),
            &card
        ));
        assert!(check(
            cond("item.count", "less_than_or_equal", Some(json!(3))),
            &card
        ));
        assert!(!check(
            cond("item.count", "less_than", Some(json!(3))),
            &card
        ));
        assert!(!check(
            cond("item.text", "greater_than", Some(json!(2))),
            &card
        ));
    }

    #[test]
    fn unknown_operator_fails_even_for_negated_operators() {
        let card = json!({});
        assert!(!check(
            cond("item.missing", "matches_regex", Some(json!("x"))),
            &card
        ));
    }

    #[test]
    fn renamed_field_reads_the_current_fact() {
        let card = json!({ "item.trusted": true });
        assert!(check(
            cond("author.trusted", "equals", Some(json!(true))),
            &card
        ));
    }

    #[test]
    fn null_group_matches_everything_and_empty_groups_follow_the_operator() {
        let card = json!({});
        assert!(evaluate_rule_group(None, &facts(card.clone())));
        assert!(evaluate_rule_group(
            Some(&Value::Null),
            &facts(card.clone())
        ));
        assert!(evaluate_rule_group(
            Some(&json!({ "operator": "AND", "conditions": [] })),
            &facts(card.clone())
        ));
        assert!(!evaluate_rule_group(
            Some(&json!({ "operator": "OR", "conditions": [] })),
            &facts(card)
        ));
    }

    #[test]
    fn group_without_conditions_list_is_unmatched() {
        let card = facts(json!({}));
        assert!(!evaluate_rule_group(
            Some(&json!({ "operator": "AND" })),
            &card
        ));
        assert!(!evaluate_rule_group(Some(&json!(5)), &card));
    }

    #[test]
    fn explain_reports_failed_leaves_with_their_actual_value() {
        let card = facts(json!({ "item.title": "x", "item.labels": ["a"] }));
        let group = json!({
            "operator": "AND",
            "conditions": [
                { "field": "item.title", "operator": "equals", "value": "x" },
                { "field": "item.labels", "operator": "contains", "value": "auto" }
            ]
        });
        let explained = explain_rule_group(Some(&group), &card);
        assert!(!explained.matched);
        assert_eq!(
            explained.failed,
            vec![json!({
                "field": "item.labels",
                "operator": "contains",
                "value": "auto",
                "actual": ["a"]
            })]
        );
    }

    #[test]
    fn explain_flattens_failures_of_nested_groups_and_clears_them_on_match() {
        let card = facts(json!({ "item.title": "x" }));
        let unmatched_or = json!({
            "operator": "OR",
            "conditions": [
                { "field": "item.title", "operator": "equals", "value": "y" },
                { "field": "item.missing", "operator": "exists" }
            ]
        });
        let group = json!({
            "operator": "AND",
            "conditions": [
                { "field": "item.title", "operator": "equals", "value": "x" },
                unmatched_or
            ]
        });
        let explained = explain_rule_group(Some(&group), &card);
        assert!(!explained.matched);
        assert_eq!(explained.failed.len(), 2);
        assert_eq!(explained.failed[1]["actual"], Value::Null);

        let matched_or = json!({
            "operator": "OR",
            "conditions": [
                { "field": "item.title", "operator": "equals", "value": "x" },
                { "field": "item.missing", "operator": "exists" }
            ]
        });
        let explained = explain_rule_group(Some(&matched_or), &card);
        assert!(explained.matched);
        assert!(explained.failed.is_empty());
    }

    #[test]
    fn explain_agrees_with_evaluate() {
        let card = facts(json!({ "item.title": "x", "item.n": 2 }));
        let group = json!({
            "operator": "OR",
            "conditions": [
                { "field": "item.n", "operator": "greater_than", "value": 5 },
                { "operator": "AND", "conditions": [
                    { "field": "item.title", "operator": "in", "value": ["x"] }
                ] }
            ]
        });
        assert_eq!(
            explain_rule_group(Some(&group), &card).matched,
            evaluate_rule_group(Some(&group), &card)
        );
        assert!(evaluate_rule_group(Some(&group), &card));
    }

    #[test]
    fn contract_rules_is_the_rule_evaluator() {
        let group = json!({ "operator": "AND", "conditions": [{ "field": "item.trusted", "operator": "equals", "value": true }] });
        let card = facts(json!({ "item.trusted": true }));
        assert!(RuleEvaluator::matches(&ContractRules, &group, &card));
    }
}
