use std::error::Error;

use scarlett_core::board_engine::rule_group::{
    evaluate_rule_group, explain_rule_group, tests_field,
};
use serde_json::{Map, Value};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/rule_group.jsonl");

#[test]
fn rule_group_matches_shipped_engine_on_every_recorded_case() -> TestResult {
    let mut graded = 0usize;
    for line in FIXTURE.lines() {
        let case: Value = serde_json::from_str(line)?;
        let Some(expected) = case.get("matched").and_then(Value::as_bool) else {
            continue;
        };
        let facts: &Map<String, Value> = case
            .get("facts")
            .and_then(Value::as_object)
            .ok_or("case without facts")?;
        let group = case.get("group");
        assert_eq!(evaluate_rule_group(group, facts), expected, "{case}");
        let explained = explain_rule_group(group, facts);
        assert_eq!(
            Some(explained.matched),
            case.get("explainedMatched").and_then(Value::as_bool),
            "{case}"
        );
        let failed = case
            .get("failed")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        assert_eq!(explained.failed, failed, "{case}");
        graded += 1;
    }
    assert!(graded > 2000, "replayed only {graded} recorded cases");
    Ok(())
}

#[test]
fn contract_and_js_evaluators_keep_their_absent_conditions_contracts() {
    let facts = Map::new();
    for operator in ["AND", "OR"] {
        let group = serde_json::json!({ "operator": operator });
        let contract =
            scarlett_core::board_engine::rules::evaluate_rule_group(Some(&group), &facts);
        let js = evaluate_rule_group(Some(&group), &facts);
        assert!(!contract, "contract groups require conditions");
        assert_eq!(js, operator == "AND", "JS groups default conditions to []");
    }

    let non_object = serde_json::json!(5);
    assert!(!scarlett_core::board_engine::rules::evaluate_rule_group(
        Some(&non_object),
        &facts
    ));
    assert!(!evaluate_rule_group(Some(&non_object), &facts));

    let non_array = serde_json::json!({ "operator": "AND", "conditions": null });
    assert!(!scarlett_core::board_engine::rules::evaluate_rule_group(
        Some(&non_array),
        &facts
    ));
    assert!(evaluate_rule_group(Some(&non_array), &facts));
}

#[test]
fn both_value_engines_use_javascript_whitespace_for_equals() {
    let facts = serde_json::json!({ "item.title": "\u{feff}x" })
        .as_object()
        .cloned()
        .unwrap_or_default();
    let group = serde_json::json!({
        "operator": "AND",
        "conditions": [{ "field": "item.title", "operator": "equals", "value": "x" }]
    });
    assert!(scarlett_core::board_engine::rules::evaluate_rule_group(
        Some(&group),
        &facts
    ));
    assert!(evaluate_rule_group(Some(&group), &facts));

    let facts = serde_json::json!({ "item.title": "\u{85}x" })
        .as_object()
        .cloned()
        .unwrap_or_default();
    assert!(!scarlett_core::board_engine::rules::evaluate_rule_group(
        Some(&group),
        &facts
    ));
    assert!(!evaluate_rule_group(Some(&group), &facts));
}

#[test]
fn tests_field_matches_shipped_engine() -> TestResult {
    let line = FIXTURE
        .lines()
        .find(|line| line.contains("\"testsField\""))
        .ok_or("testsField record missing")?;
    let record: Value = serde_json::from_str(line)?;
    let expected: Vec<bool> = record["testsField"]
        .as_array()
        .ok_or("testsField must be an array")?
        .iter()
        .map(|value| value.as_bool().unwrap_or(false))
        .collect();
    let group: Value = serde_json::json!({"operator": "AND", "conditions": [{"field": "item.labels", "operator": "contains", "value": "bug"}]});
    let nested: Value = serde_json::json!({"operator": "OR", "conditions": [{"operator": "AND", "conditions": [{"field": "pullRequest.trusted", "operator": "equals", "value": true}]}]});
    assert_eq!(
        vec![
            tests_field(Some(&group), "item.labels"),
            tests_field(Some(&nested), "pullRequest.trusted"),
            tests_field(Some(&group), "item.title"),
        ],
        expected
    );
    Ok(())
}
