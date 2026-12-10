//! Replays `rust/parity/dispatcher-oracle/route-event.mjs` output, captured by executing the
//! shipped factory-contract rule engine, against `rule_group`. Every case must agree on the
//! verdict and, when it fails, on the failed leaves.

use std::error::Error;

use factory_board_engine::rule_group::{evaluate_rule_group, explain_rule_group, tests_field};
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
