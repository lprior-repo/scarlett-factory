//! Replays `parity/om/observation_groups.json`, captured from the pinned `@mastra/memory` bundle,
//! against the native observation-group strip, parse, wrap and reflector-prompt functions.
use std::{error::Error, io};

use mastra_memory::om::observation_groups::{
    parse_observation_groups, strip_observation_groups, wrap_observation_group,
};
use mastra_memory::om::reflector::build_reflector_prompt;
use serde_json::{Value, json};

const CAPTURE: &str = include_str!("../parity/om/observation_groups.json");

type TestResult = Result<(), Box<dyn Error>>;

fn cases() -> Result<Vec<Value>, serde_json::Error> {
    serde_json::from_str(CAPTURE)
}

fn str_field<'a>(case: &'a Value, key: &str) -> Result<&'a str, io::Error> {
    case[key]
        .as_str()
        .ok_or_else(|| io::Error::other(format!("fixture field `{key}` is not a string")))
}

fn input_of(case: &Value) -> Result<&str, io::Error> {
    str_field(case, "input")
}

#[test]
fn strip_matches_original_for_every_case() -> TestResult {
    let mut checked = 0;
    for case in cases()? {
        let Some(expected) = case.get("strip") else {
            continue;
        };
        let input = input_of(&case)?;
        assert_eq!(
            strip_observation_groups(input),
            expected.as_str().unwrap_or_default(),
            "strip mismatch for input {input:?}"
        );
        checked += 1;
    }
    assert_eq!(checked, 10, "every strip fixture must be replayed");
    Ok(())
}

#[test]
fn parse_matches_original_for_every_case() -> TestResult {
    let mut checked = 0;
    for case in cases()? {
        let Some(expected) = case.get("parse") else {
            continue;
        };
        let input = input_of(&case)?;
        let actual: Vec<Value> = parse_observation_groups(input)
            .into_iter()
            .map(|group| json!({ "id": group.id, "range": group.range, "kind": group.kind, "content": group.content }))
            .collect();
        assert_eq!(
            Value::Array(actual),
            *expected,
            "parse mismatch for input {input:?}"
        );
        checked += 1;
    }
    assert_eq!(checked, 10, "every parse fixture must be replayed");
    Ok(())
}

#[test]
fn wrap_matches_original() -> TestResult {
    let case = cases()?
        .into_iter()
        .find(|case| case.get("wrap").is_some())
        .ok_or_else(|| io::Error::other("wrap fixture missing"))?;
    let expected = str_field(&case, "wrap")?;
    let actual = wrap_observation_group(
        "  * 🔴 wrapped body  \n",
        "O1-O2",
        "fixedid",
        Some("reflection"),
    );
    assert_eq!(actual, expected);
    Ok(())
}

#[test]
fn reflector_prompt_with_groups_matches_original() -> TestResult {
    let case = cases()?
        .into_iter()
        .find(|case| case.get("reflector").is_some())
        .ok_or_else(|| io::Error::other("reflector fixture missing"))?;
    let expected = str_field(&case, "reflector")?;
    let observations = "<observation-group id=\"a\" range=\"O1-O2\">\n* 🔴 kept\n</observation-group>\n\n\n\n* 🟡 flat";
    let actual = build_reflector_prompt(observations, Some("focus"), 1, false);
    assert_eq!(actual, expected);
    Ok(())
}
