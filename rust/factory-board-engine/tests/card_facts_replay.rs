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

/// Normalize a Value for comparison: convert all numbers to f64, then compare.
/// JS JSON has one number type (f64); Rust's serde_json distinguishes i64 vs f64.
fn value_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(na), Value::Number(nb)) => {
            // Both are numbers; compare as f64
            na.as_f64() == nb.as_f64()
        }
        (Value::Object(oa), Value::Object(ob)) => {
            // Same keys, all values equal
            let keys: std::collections::HashSet<String> = oa.keys().cloned().collect();
            if ob.keys().cloned().collect::<std::collections::HashSet<_>>() != keys {
                return false;
            }
            keys.iter().all(|k| {
                value_eq(
                    oa.get(k).expect("key exists"),
                    ob.get(k).expect("key exists"),
                )
            })
        }
        (Value::Array(aa), Value::Array(ab)) => {
            if aa.len() != ab.len() {
                return false;
            }
            aa.iter().zip(ab.iter()).all(|(x, y)| value_eq(x, y))
        }
        _ => a == b,
    }
}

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
            if !value_eq(&Value::Object(actual.clone()), &Value::Object(expected_obj.clone())) {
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