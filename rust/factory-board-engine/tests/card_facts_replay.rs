#![allow(clippy::panic)]
#![allow(clippy::unwrap_used)]
#![allow(clippy::unnecessary_unwrap)]
#![allow(clippy::vec_init_then_push)]
//! Replays `cardRuleFacts` captured from the original (Node 20) over the full 1563-row fixture.
//! Each case is an item and the rule facts it produces.

use std::collections::HashMap;
use std::error::Error;

use factory_board_engine::card_facts::card_rule_facts;
use serde_json::Value;

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/card_facts.json");

/// Normalize a Value for comparison: convert all numbers to f64, then compare.
/// JS JSON has one number type (f64); Rust's serde_json distinguishes i64 vs f64.
fn value_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(na), Value::Number(nb)) => na.as_f64() == nb.as_f64(),
        (Value::Object(oa), Value::Object(ob)) => {
            let keys: std::collections::HashSet<String> = oa.keys().cloned().collect();
            if ob.keys().cloned().collect::<std::collections::HashSet<_>>() != keys {
                return false;
            }
            keys.iter()
                .all(|k| value_eq(oa.get(k).unwrap(), ob.get(k).unwrap()))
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

/// Find and report the first differing leaf between two Values.
fn first_diff(a: &Value, b: &Value, path: String) -> Option<String> {
    match (a, b) {
        (Value::Number(na), Value::Number(nb)) => {
            if na.as_f64() != nb.as_f64() {
                Some(format!("{}: expected {} got {}", path, nb, na))
            } else {
                None
            }
        }
        (Value::Object(oa), Value::Object(ob)) => {
            // Check for missing keys in actual
            for k in ob.keys() {
                if !oa.contains_key(k) {
                    return Some(format!(
                        "{}: expected has key {} with value {}, actual missing",
                        path,
                        k,
                        ob.get(k).unwrap()
                    ));
                }
            }
            // Check for extra keys in actual
            for k in oa.keys() {
                if !ob.contains_key(k) {
                    return Some(format!(
                        "{}: actual has extra key {} with value {}",
                        path,
                        k,
                        oa.get(k).unwrap()
                    ));
                }
            }
            // Check values for each key
            for k in oa.keys() {
                if let Some(diff) = first_diff(
                    oa.get(k).unwrap(),
                    ob.get(k).unwrap(),
                    format!("{}.{}", path, k),
                ) {
                    return Some(diff);
                }
            }
            None
        }
        (Value::Array(aa), Value::Array(ab)) => {
            if aa.len() != ab.len() {
                return Some(format!(
                    "{}: expected array len {} got {}",
                    path,
                    ab.len(),
                    aa.len()
                ));
            }
            for (i, (x, y)) in aa.iter().zip(ab.iter()).enumerate() {
                if let Some(diff) = first_diff(x, y, format!("{}[{}]", path, i)) {
                    return Some(diff);
                }
            }
            None
        }
        _ => {
            if !value_eq(a, b) {
                Some(format!(
                    "{}: expected {} got {}",
                    path,
                    serde_json::to_string(b).unwrap_or_default(),
                    serde_json::to_string(a).unwrap_or_default()
                ))
            } else {
                None
            }
        }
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
    let mut by_pointer: HashMap<String, Vec<String>> = HashMap::new();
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
            if !value_eq(
                &Value::Object(actual.clone()),
                &Value::Object(expected_obj.clone()),
            ) {
                eprintln!(
                    "DEBUG test: case {} has item.key={}",
                    index,
                    actual.contains_key("item.key")
                );
                let diff = first_diff(
                    &Value::Object(actual.clone()),
                    &Value::Object(expected_obj.clone()),
                    "root".to_string(),
                );
                let diff_str = diff.clone().unwrap_or_else(|| "unknown diff".to_string());
                let msg = format!("case {index}: {}", diff_str);
                failures.push(msg);
                if let Some(d) = diff {
                    let pointer = if let Some((p, _)) = d.split_once(':') {
                        p.to_string()
                    } else {
                        d
                    };
                    by_pointer
                        .entry(pointer)
                        .or_default()
                        .push(format!("case {index}"));
                }
            }
        }
    }
    if !failures.is_empty() {
        // Print failures grouped by pointer
        let mut pointers: Vec<(&String, &Vec<String>)> = by_pointer.iter().collect();
        pointers.sort_by(|a, b| a.0.cmp(b.0));
        for (pointer, cases) in pointers {
            eprintln!(
                "{} ({}) — first 2: {}",
                pointer,
                cases.len(),
                cases
                    .iter()
                    .take(2)
                    .map(|c| c.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        eprintln!("\nFirst 5 raw failures:");
        for f in failures.iter().take(5) {
            eprintln!("{}", f);
        }
        assert!(
            failures.is_empty(),
            "Card facts replay: {} cases failed",
            failures.len()
        );
    }
    Ok(())
}
