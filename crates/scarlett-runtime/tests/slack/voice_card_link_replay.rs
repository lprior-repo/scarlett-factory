#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]

use std::sync::Arc;

use serde_json::Value;

const FIXTURES: &str = include_str!("fixtures/slack_voice_card_link.jsonl");

#[test]
fn captured_run_factory_failure_is_a_rejection() {
    let case = FIXTURES
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|case| case["kind"] == "run-factory-failure")
        .expect("the fixture captures the run factory rejection");
    assert_eq!(case["input"]["run"], "throws");
    assert_eq!(case["expected"]["rejected"]["message"], "run lookup down");
}
