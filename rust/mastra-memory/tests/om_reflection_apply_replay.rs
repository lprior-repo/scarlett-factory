//! Replays `parity/om/reflection_apply.json`, captured from the pinned `@mastra/memory` dist by
//! `parity/om/gen_om_reflection_apply.mjs`, against `mastra_memory::om::reflection_apply`: the generation
//! rollover decision after a reflection write, and the buffered-activation text.
use std::error::Error;

use mastra_memory::om::reflection_apply::{
    ReturnedRecord, Supersession, buffered_activation_text, is_reflection_applied,
};
use serde_json::Value;

const CAPTURE: &str = include_str!("../parity/om/reflection_apply.json");

type TestResult = Result<(), Box<dyn Error>>;

fn str_field<'a>(value: &'a Value, key: &str) -> Result<&'a str, Box<dyn Error>> {
    value[key]
        .as_str()
        .ok_or_else(|| format!("fixture field `{key}` is not a string").into())
}

fn array<'a>(doc: &'a Value, key: &str) -> Result<&'a Vec<Value>, Box<dyn Error>> {
    doc[key]
        .as_array()
        .ok_or_else(|| format!("fixture `{key}` is not an array").into())
}

fn supersession(returned: &Value) -> Result<Supersession<'_>, Box<dyn Error>> {
    Ok(match returned.get("supersededBy") {
        None => Supersession::Undefined,
        Some(Value::Null) => Supersession::Null,
        Some(Value::String(id)) => Supersession::Id(id),
        Some(other) => return Err(format!("unexpected supersededBy {other}").into()),
    })
}

#[test]
fn rollover_decision_matches_original_for_every_case() -> TestResult {
    let doc: Value = serde_json::from_str(CAPTURE)?;
    let cases = array(&doc, "applyCases")?;
    if cases.is_empty() {
        return Err("no rollover cases captured".into());
    }
    for case in cases {
        let name = str_field(case, "name")?;
        let returned = &case["returned"];
        let record = ReturnedRecord {
            id: str_field(returned, "id")?,
            superseded_by: supersession(returned)?,
        };
        let applied = is_reflection_applied(
            record,
            str_field(case, "newRecordId")?,
            str_field(case, "reflectedRecordId")?,
        );
        let want = case["applied"]
            .as_bool()
            .ok_or_else(|| format!("{name}: applied is not a boolean"))?;
        if applied != want {
            return Err(format!("{name}: applied {applied}, original {want}").into());
        }
    }
    Ok(())
}

#[test]
fn activation_text_matches_original_for_every_case() -> TestResult {
    let doc: Value = serde_json::from_str(CAPTURE)?;
    let cases = array(&doc, "activationInputs")?;
    if cases.is_empty() {
        return Err("no activation cases captured".into());
    }
    for case in cases {
        let name = str_field(case, "name")?;
        let line_count = case["reflectedLineCount"]
            .as_u64()
            .ok_or_else(|| format!("{name}: reflectedLineCount is not an integer"))?;
        let text = buffered_activation_text(
            str_field(case, "bufferedReflection")?,
            str_field(case, "observations")?,
            usize::try_from(line_count)?,
        );
        if text != str_field(case, "text")? {
            return Err(format!("{name}: activation text differs from original").into());
        }
    }
    Ok(())
}
