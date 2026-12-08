#![allow(clippy::panic)]
#![allow(clippy::unwrap_used)]
#![allow(clippy::unnecessary_unwrap)]
#![allow(clippy::vec_init_then_push)]
//! Replays `cardRuleFacts` captured from the original (Node 20) over the full 1563-row fixture.
//! Each case is an item and the rule facts it produces.

use std::error::Error;

use factory_board_engine::card_facts::card_rule_facts;
use serde_json::Value;

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/card_facts.json");

#[test]
fn card_facts_match_original() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let cases = fixture
        .get("cases")
        .and_then(Value::as_array)
        .ok_or("cases must be an array")?;
    let mut failures = Vec::new();
    for (index, case) in cases.iter().enumerate() {
        let input = case
            .get("input")
            .and_then(Value::as_object)
            .ok_or("input must be an object")?;
        let expected = case.get("output");
        let actual = card_rule_facts(input);
        if let Some(expected) = expected {
            let expected_obj = expected
                .as_object()
                .ok_or("output must be an object")?
                .clone();
            if actual != expected_obj {
                failures.push(format!(
                    "case {index}: item {input:?}\nexpected {expected_obj:?}\ngot      {actual:?}"
                ));
            }
        }
    }
    if !failures.is_empty() {
        for f in failures.iter().take(10) {
            eprintln!("{}", f);
        }
        if failures.len() > 10 {
            eprintln!("{} more failures", failures.len() - 10);
        }
        assert!(
            failures.is_empty(),
            "Card facts replay: {} cases failed",
            failures.len()
        );
    }
    Ok(())
}
