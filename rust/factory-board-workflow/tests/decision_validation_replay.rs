//! Replays `validateFactoryRuleDecision` / `validateFactoryRuleDecisions` (`@mastra/factory`
//! `rules/validation.js`) over the JS-captured cases in `tests/fixtures/decision_validation.json`.
//! Every row compares the full decoded output, or the exact error message, against JavaScript.

use factory_board_workflow::transition::decision_validation::{
    validate_factory_rule_decision, validate_factory_rule_decisions,
};
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/decision_validation.json");

fn replay_row(row: &Value) -> Result<(), String> {
    let input = &row["input"];
    let depth = row["causalDepth"].as_u64().ok_or("causalDepth")? as u32;
    let actual = match row["call"].as_str() {
        Some("decision") => validate_factory_rule_decision(input, depth),
        Some("decisions") => {
            let values = input.as_array().ok_or("decisions input must be an array")?;
            validate_factory_rule_decisions(values, depth).map(Value::Array)
        }
        other => return Err(format!("unknown call {other:?}")),
    };
    let expected_ok = row["ok"].as_bool().ok_or("ok")?;
    match (actual, expected_ok) {
        (Ok(value), true) if value == row["output"] => Ok(()),
        (Err(failure), false) if failure.message == row["error"].as_str().unwrap_or_default() => {
            Ok(())
        }
        (actual, _) => Err(format!("{row}\n  rust => {actual:?}")),
    }
}

#[test]
fn every_captured_case_matches_js() -> Result<(), String> {
    let doc: Value = serde_json::from_str(FIXTURE).map_err(|e| e.to_string())?;
    let cases = doc["cases"].as_array().ok_or("cases")?;
    let (mut ok, mut err) = (0usize, 0usize);
    let mut failures = Vec::new();
    for row in cases {
        if row["ok"].as_bool() == Some(true) {
            ok += 1;
        } else {
            err += 1;
        }
        if let Err(message) = replay_row(row) {
            failures.push(message);
        }
    }
    assert!(ok > 0 && err > 0, "fixture must cover both outcomes");
    assert!(
        failures.is_empty(),
        "{} divergences:\n{}",
        failures.len(),
        failures.join("\n")
    );
    Ok(())
}
