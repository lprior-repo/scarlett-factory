//! Replays `evaluateRuleGroup` captured from the original (node 20) against `FactRules`.
//! Each case is a group (absent or `null` matches everything), the card's facts, and the verdict.

use std::error::Error;

use factory_board_engine::board::group_matches;
use factory_board_engine::rule_group::FactRules;
use serde_json::Value;

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/rule_group.json");

#[test]
fn rule_group_matches_original() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let cases = fixture
        .get("cases")
        .and_then(Value::as_array)
        .ok_or("cases must be an array")?;
    let mut failures = Vec::new();
    let mut matched_count = 0;
    for (index, case) in cases.iter().enumerate() {
        let facts = case
            .get("facts")
            .and_then(Value::as_object)
            .ok_or("facts must be an object")?;
        let expected = case
            .get("matched")
            .and_then(Value::as_bool)
            .ok_or("matched must be a bool")?;
        let actual = group_matches(case.get("group"), facts, &FactRules);
        matched_count += usize::from(actual);
        if actual != expected {
            failures.push(format!("case {index}: expected {expected}, got {actual}"));
        }
    }
    assert!(
        failures.is_empty(),
        "{} mismatches: {failures:?}",
        failures.len()
    );
    assert!(
        matched_count > 0 && matched_count < cases.len(),
        "fixture must cover both verdicts"
    );
    Ok(())
}
