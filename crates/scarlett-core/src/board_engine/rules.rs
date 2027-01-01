use serde_json::{Map, Value};

use crate::board_engine::board::RuleEvaluator;

pub(crate) fn current_field(field: &str) -> &str {
    match field {
        "author.trusted" => "item.trusted",
        other => other,
    }
}

pub(crate) use crate::domain::js_text::js_trim;

pub(crate) fn same_value(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::String(left), Value::String(right)) => {
            js_trim(left).to_lowercase() == js_trim(right).to_lowercase()
        }
        (Value::Number(left), Value::Number(right)) => left.as_f64() == right.as_f64(),
        (Value::Array(_) | Value::Object(_), _) | (_, Value::Array(_) | Value::Object(_)) => false,
        _ => left == right,
    }
}

fn same(left: &Value, right: Option<&Value>) -> bool {
    right.is_some_and(|right| same_value(left, right))
}

fn matches(actual: &Value, expected: Option<&Value>) -> bool {
    match actual {
        Value::Array(entries) => entries.iter().any(|entry| same(entry, expected)),
        _ => same(actual, expected),
    }
}

fn contains(actual: &Value, expected: Option<&Value>) -> bool {
    match (actual, expected) {
        (Value::Array(entries), _) => entries.iter().any(|entry| same(entry, expected)),
        (Value::String(actual), Some(Value::String(expected))) => {
            actual.to_lowercase().contains(&expected.to_lowercase())
        }
        _ => false,
    }
}

fn compare(actual: &Value, expected: Option<&Value>, test: fn(f64, f64) -> bool) -> bool {
    match (actual.as_f64(), expected.and_then(Value::as_f64)) {
        (Some(actual), Some(expected)) => test(actual, expected),
        _ => false,
    }
}

pub(crate) fn present(actual: Option<&Value>) -> Option<&Value> {
    actual.filter(|value| match value {
        Value::Null => false,
        Value::Array(entries) => !entries.is_empty(),
        _ => true,
    })
}

pub fn evaluate_condition(condition: &Value, facts: &Map<String, Value>) -> bool {
    evaluate_condition_parts(
        condition.get("field").and_then(Value::as_str),
        condition.get("operator").and_then(Value::as_str),
        condition.get("value"),
        facts,
    )
}

pub(crate) fn evaluate_condition_parts(
    field: Option<&str>,
    operator: Option<&str>,
    expected: Option<&Value>,
    facts: &Map<String, Value>,
) -> bool {
    let actual = field.and_then(|field| facts.get(current_field(field)));
    let present_value = present(actual);
    match operator {
        Some("exists") => present_value.is_some(),
        Some("not_exists") => present_value.is_none(),
        Some("equals") => present_value.is_some_and(|actual| matches(actual, expected)),
        Some("not_equals") => present_value.is_none_or(|actual| !matches(actual, expected)),
        Some("contains") => present_value.is_some_and(|actual| contains(actual, expected)),
        Some("not_contains") => present_value.is_none_or(|actual| !contains(actual, expected)),
        Some("in") => present_value.is_some_and(|actual| {
            expected
                .and_then(Value::as_array)
                .is_some_and(|candidates| {
                    candidates
                        .iter()
                        .any(|candidate| matches(actual, Some(candidate)))
                })
        }),
        Some("not_in") => present_value.is_none_or(|actual| {
            expected.and_then(Value::as_array).is_none_or(|candidates| {
                !candidates
                    .iter()
                    .any(|candidate| matches(actual, Some(candidate)))
            })
        }),
        Some("greater_than") => actual_number(actual, expected, |left, right| left > right),
        Some("less_than") => actual_number(actual, expected, |left, right| left < right),
        Some("greater_than_or_equal") => {
            actual_number(actual, expected, |left, right| left >= right)
        }
        Some("less_than_or_equal") => actual_number(actual, expected, |left, right| left <= right),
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

pub(crate) fn actual_of<'a>(facts: &'a Map<String, Value>, field: &str) -> &'a Value {
    facts.get(current_field(field)).unwrap_or(&Value::Null)
}

pub(crate) fn aggregate_rule_matches(
    operator_is_and: bool,
    results: impl IntoIterator<Item = bool>,
) -> bool {
    if operator_is_and {
        results.into_iter().all(|matched| matched)
    } else {
        results.into_iter().any(|matched| matched)
    }
}

pub(crate) fn aggregate_rule_results<F>(
    operator_is_and: bool,
    results: impl IntoIterator<Item = (bool, Vec<F>)>,
) -> (bool, Vec<F>) {
    let mut matched = operator_is_and;
    let mut failed = Vec::new();
    for (result_matched, result_failed) in results {
        if operator_is_and {
            matched &= result_matched;
        } else {
            matched |= result_matched;
        }
        failed.extend(result_failed);
    }
    if matched {
        failed.clear();
    }
    (matched, failed)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Explanation {
    pub matched: bool,
    pub failed: Vec<Value>,
}

const MAX_RULE_GROUP_DEPTH: usize = 32;

// Reject the whole group before evaluation, including an oversized branch of an OR.
// Iterative walk with an explicit depth stack. A nested group at depth
// remaining == 0 fails, matching the recursive bound.
fn group_depth_ok(group: &Value, remaining: usize) -> bool {
    let mut stack: Vec<(&Value, usize)> = vec![(group, remaining)];
    while let Some((node, depth)) = stack.pop() {
        let Some(next) = depth.checked_sub(1) else {
            return false;
        };
        let Some(items) = node.get("conditions").and_then(Value::as_array) else {
            continue;
        };
        for child in items {
            if child.get("conditions").is_some() {
                stack.push((child, next));
            }
        }
    }
    true
}

pub fn explain_rule_group(group: Option<&Value>, facts: &Map<String, Value>) -> Explanation {
    explain_rule_group_with_absent_conditions(group, facts, false)
}

pub(crate) fn explain_rule_group_with_absent_conditions(
    group: Option<&Value>,
    facts: &Map<String, Value>,
    absent_conditions_are_empty: bool,
) -> Explanation {
    if group.is_some_and(|group| !group_depth_ok(group, MAX_RULE_GROUP_DEPTH)) {
        return Explanation {
            matched: false,
            failed: Vec::new(),
        };
    }
    explain_checked(group, facts, absent_conditions_are_empty)
}

fn explain_checked(
    group: Option<&Value>,
    facts: &Map<String, Value>,
    absent_conditions_are_empty: bool,
) -> Explanation {
    let Some(group) = group.filter(|group| !group.is_null()) else {
        return Explanation {
            matched: true,
            failed: Vec::new(),
        };
    };
    let Some(members) = group.get("conditions").and_then(Value::as_array) else {
        let matched = absent_conditions_are_empty
            && group.get("operator").and_then(Value::as_str) == Some("AND");
        return Explanation {
            matched,
            failed: Vec::new(),
        };
    };
    let mut results = Vec::with_capacity(members.len());
    for member in members {
        results.push(if member.get("conditions").is_some() {
            explain_checked(Some(member), facts, absent_conditions_are_empty)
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
            failed.insert("actual".to_owned(), actual_of(facts, field).clone());
            Explanation {
                matched: false,
                failed: vec![Value::Object(failed)],
            }
        });
    }
    let (matched, failed) = aggregate_rule_results(
        group.get("operator").and_then(Value::as_str) == Some("AND"),
        results
            .into_iter()
            .map(|result| (result.matched, result.failed)),
    );
    Explanation { matched, failed }
}

pub fn evaluate_rule_group(group: Option<&Value>, facts: &Map<String, Value>) -> bool {
    evaluate_rule_group_with_absent_conditions(group, facts, false)
}

pub(crate) fn evaluate_rule_group_with_absent_conditions(
    group: Option<&Value>,
    facts: &Map<String, Value>,
    absent_conditions_are_empty: bool,
) -> bool {
    if group.is_some_and(|group| !group_depth_ok(group, MAX_RULE_GROUP_DEPTH)) {
        return false;
    }
    evaluate_checked(group, facts, absent_conditions_are_empty)
}

fn evaluate_checked(
    group: Option<&Value>,
    facts: &Map<String, Value>,
    absent_conditions_are_empty: bool,
) -> bool {
    let Some(group) = group.filter(|group| !group.is_null()) else {
        return true;
    };
    let Some(members) = group.get("conditions").and_then(Value::as_array) else {
        return absent_conditions_are_empty
            && group.get("operator").and_then(Value::as_str) == Some("AND");
    };
    let operator_is_and = group.get("operator").and_then(Value::as_str) == Some("AND");
    aggregate_rule_matches(
        operator_is_and,
        members.iter().map(|member| {
            if member.get("conditions").is_some() {
                evaluate_checked(Some(member), facts, absent_conditions_are_empty)
            } else {
                evaluate_condition(member, facts)
            }
        }),
    )
}

pub fn tests_field(group: Option<&Value>, field: &str) -> bool {
    if group.is_some_and(|group| !group_depth_ok(group, MAX_RULE_GROUP_DEPTH)) {
        return false;
    }
    tests_checked(group, field)
}

fn tests_checked(group: Option<&Value>, field: &str) -> bool {
    group.is_some_and(|group| {
        group
            .get("conditions")
            .and_then(Value::as_array)
            .is_some_and(|members| {
                members.iter().any(|member| {
                    if member.get("conditions").is_some() {
                        tests_checked(Some(member), field)
                    } else {
                        member.get("field").and_then(Value::as_str) == Some(field)
                    }
                })
            })
    })
}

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
    fn oversized_groups_fail_closed_even_under_or() {
        let facts = Map::new();
        let mut group = json!({"operator":"AND","conditions":[]});
        for _ in 1..MAX_RULE_GROUP_DEPTH {
            group = json!({"operator":"AND","conditions":[group]});
        }
        assert!(evaluate_rule_group(Some(&group), &facts));
        let over = json!({"operator":"OR","conditions":[{"operator":"AND","conditions":[]},group,{"field":"foo"}]});
        assert!(!evaluate_rule_group(Some(&over), &facts));
        assert!(!explain_rule_group(Some(&over), &facts).matched);
        assert!(!tests_field(Some(&over), "foo"));
    }

    #[test]
    fn group_depth_ok_accepts_32_rejects_33_and_oversized_branch() {
        // Depth 32: nest 32 levels (root depth 32, leaf at depth 1).
        let mut depth32 = json!({"operator": "AND", "conditions": []});
        for _ in 1..32 {
            depth32 = json!({"operator": "AND", "conditions": [depth32]});
        }
        assert!(group_depth_ok(&depth32, MAX_RULE_GROUP_DEPTH));
        // Depth 33: one more nesting level.
        let mut depth33 = json!({"operator": "AND", "conditions": []});
        for _ in 1..33 {
            depth33 = json!({"operator": "AND", "conditions": [depth33]});
        }
        assert!(!group_depth_ok(&depth33, MAX_RULE_GROUP_DEPTH));
        // Oversized branch beside a valid one.
        let over = json!({"operator": "OR", "conditions": [
            {"operator": "AND", "conditions": []},
            depth33,
            {"field": "foo"}
        ]});
        assert!(!group_depth_ok(&over, MAX_RULE_GROUP_DEPTH));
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
        assert!(!evaluate_rule_group(
            Some(&json!({ "operator": "AND", "conditions": null })),
            &card
        ));
        assert!(!evaluate_rule_group(Some(&json!(5)), &card));
        assert!(!explain_rule_group(Some(&json!({ "operator": "AND" })), &card).matched);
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
