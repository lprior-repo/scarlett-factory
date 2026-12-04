use mastra_contracts::vector_filter::{DEFAULT_OPERATORS, validate};
use serde_json::{Map, Value};
use std::{error::Error, io};

#[test]
fn pinned_core_filter_validation_matches_original() -> Result<(), Box<dyn Error>> {
    let mut count = 0;
    for line in include_str!("../parity/vector_filter/core.jsonl").lines() {
        let record: Value = serde_json::from_str(line)?;
        assert_eq!(record["fn"].as_str(), Some("validateVectorFilter"));
        let arguments = record["args"]
            .as_array()
            .ok_or_else(|| io::Error::other("recording has no argument array"))?;
        let operators = arguments
            .get(1)
            .and_then(Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .map(|value| {
                        value
                            .as_str()
                            .ok_or_else(|| io::Error::other("invalid recorded operator"))
                    })
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?;
        let filter = arguments.first().map_or(&Value::Null, |value| value);
        let supported = operators
            .as_deref()
            .map_or(DEFAULT_OPERATORS, |values| values);
        match validate(filter, supported) {
            Ok(()) => assert_eq!(record["ok"], Value::Bool(true), "{line}"),
            Err(error) => {
                let (kind, message) = error
                    .split_once(": ")
                    .ok_or_else(|| io::Error::other("native error lacks a type"))?;
                assert_eq!(record["error_type"].as_str(), Some(kind), "{line}");
                assert_eq!(record["error"].as_str(), Some(message), "{line}");
            }
        }
        count += 1;
    }
    assert_eq!(count, 23);
    Ok(())
}

#[test]
fn deeply_nested_filter_reports_the_innermost_invalid_operator() {
    let leaf = Value::Object(Map::from_iter([("$unsupported".into(), Value::Null)]));
    let mut filter = (0..4_096).fold(leaf, |child, _| {
        Value::Object(Map::from_iter([("metadata".into(), child)]))
    });
    let result = validate(&filter, DEFAULT_OPERATORS);
    // Consume the test input iteratively too; serde_json's value destructor is recursive.
    while let Value::Object(mut object) = filter {
        let Some(child) = object.remove("metadata") else {
            break;
        };
        filter = child;
    }
    assert_eq!(
        result.as_ref().err().map(String::as_str),
        Some("Error: Unsupported operator: $unsupported"),
    );
}
