//! Replays `parity/om/reflector_output.json`, captured from the pinned `@mastra/memory` dist by
//! `parity/om/gen_om_reflector_output.mjs`, against `mastra_memory::om::reflector_output`: the
//! reflector output parse, observation-group reconciliation and range combination.
use std::error::Error;

use mastra_memory::om::reflector_output::{
    combine_observation_group_ranges, parse_reflector_output,
    reconcile_observation_groups_from_reflection,
};
use serde_json::Value;

const CAPTURE: &str = include_str!("../parity/om/reflector_output.json");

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

fn anchor_source(doc: &Value) -> Result<String, Box<dyn Error>> {
    Ok(str_field(doc, "anchorId")?.to_owned())
}

#[test]
fn parse_matches_original_for_every_case() -> TestResult {
    let doc: Value = serde_json::from_str(CAPTURE)?;
    let anchor = anchor_source(&doc)?;
    let cases = array(&doc, "cases")?;
    if cases.is_empty() {
        return Err("no parse cases captured".into());
    }
    for case in cases {
        let name = str_field(case, "name")?;
        let output = str_field(case, "output")?;
        let source = case["source"].as_str();
        let parsed = parse_reflector_output(output, source, || anchor.clone());
        let expected = &case["expected"];

        assert_eq!(
            parsed.observations,
            str_field(expected, "observations")?,
            "{name}: observations"
        );
        assert_eq!(
            parsed.degenerate,
            expected["degenerate"]
                .as_bool()
                .ok_or_else(|| format!("{name}: degenerate is not a boolean"))?,
            "{name}: degenerate"
        );
        assert_eq!(
            parsed.suggested_continuation.as_deref(),
            expected["suggestedContinuation"].as_str(),
            "{name}: suggestedContinuation"
        );

        let expected_failures = array(expected, "extractionFailures")?;
        assert_eq!(
            parsed.extraction_failures.len(),
            expected_failures.len(),
            "{name}: extraction failure count"
        );
        for (got, want) in parsed.extraction_failures.iter().zip(expected_failures) {
            assert_eq!(got.slug, str_field(want, "slug")?, "{name}: failure slug");
            match want["error"].as_str() {
                // The original's message is V8 JSON.parse wording, so only a non-null
                // reflector-owned message is compared verbatim; the rest must be present.
                Some(exact) => assert_eq!(got.error, exact, "{name}: failure error"),
                None => assert!(!got.error.is_empty(), "{name}: failure error is empty"),
            }
        }
    }
    Ok(())
}

#[test]
fn reconcile_matches_original_for_every_probe() -> TestResult {
    let doc: Value = serde_json::from_str(CAPTURE)?;
    let anchor = anchor_source(&doc)?;
    for probe in array(&doc, "reconcile")? {
        let name = str_field(probe, "name")?;
        let got = reconcile_observation_groups_from_reflection(
            str_field(probe, "content")?,
            str_field(probe, "source")?,
            || anchor.clone(),
        );
        assert_eq!(
            got.as_deref(),
            probe["expected"].as_str(),
            "{name}: reconcile result"
        );
    }
    Ok(())
}

#[test]
fn combine_matches_original_for_every_probe() -> TestResult {
    let doc: Value = serde_json::from_str(CAPTURE)?;
    for probe in array(&doc, "combine")? {
        let name = str_field(probe, "name")?;
        let ranges = array(probe, "ranges")?
            .iter()
            .map(|range| {
                range
                    .as_str()
                    .ok_or_else(|| format!("{name}: range is not a string"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let got = combine_observation_group_ranges(ranges.into_iter());
        assert_eq!(got, str_field(probe, "expected")?, "{name}: combined range");
    }
    Ok(())
}
