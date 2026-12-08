//! Replays `parity/om/degenerate.json`, captured from the pinned `@mastra/memory` dist by
//! `parity/om/gen_om_degenerate.mjs`, against `mastra_memory::om::degenerate`: the repetition analysis,
//! the detector, observation-line truncation, and ephemeral anchor stripping.
use std::error::Error;

use mastra_memory::om::degenerate::{
    analyze_degenerate_repetition, detect_degenerate_repetition, sanitize_observation_lines,
    strip_ephemeral_anchor_ids,
};
use serde_json::Value;

const CAPTURE: &str = include_str!("../parity/om/degenerate.json");

type TestResult = Result<(), Box<dyn Error>>;

fn str_field<'a>(value: &'a Value, key: &str) -> Result<&'a str, Box<dyn Error>> {
    value[key]
        .as_str()
        .ok_or_else(|| format!("fixture field `{key}` is not a string").into())
}

fn usize_field(value: &Value, key: &str) -> Result<usize, Box<dyn Error>> {
    let number = value[key]
        .as_u64()
        .ok_or_else(|| format!("fixture field `{key}` is not an unsigned integer"))?;
    Ok(usize::try_from(number)?)
}

fn bool_field(value: &Value, key: &str) -> Result<bool, Box<dyn Error>> {
    value[key]
        .as_bool()
        .ok_or_else(|| format!("fixture field `{key}` is not a boolean").into())
}

fn array<'a>(doc: &'a Value, key: &str) -> Result<&'a Vec<Value>, Box<dyn Error>> {
    doc[key]
        .as_array()
        .ok_or_else(|| format!("fixture `{key}` is not an array").into())
}

#[test]
fn analysis_matches_original_for_every_case() -> TestResult {
    let doc: Value = serde_json::from_str(CAPTURE)?;
    let cases = doc["analysis"]
        .as_object()
        .ok_or("fixture `analysis` is not an object")?;
    if cases.is_empty() {
        return Err("no analysis cases captured".into());
    }
    for (name, case) in cases {
        let input = str_field(case, "input")?;
        let analysis = analyze_degenerate_repetition(input);
        assert_eq!(
            analysis.window_text,
            str_field(case, "windowText")?,
            "{name}: windowText"
        );
        assert_eq!(
            analysis.total_windows,
            usize_field(case, "totalWindows")?,
            "{name}: totalWindows"
        );
        assert_eq!(
            analysis.duplicate_windows,
            usize_field(case, "duplicateWindows")?,
            "{name}: duplicateWindows"
        );
        let top: Vec<u16> = str_field(case, "topWindow")?.encode_utf16().collect();
        assert_eq!(analysis.top_window, top, "{name}: topWindow");
        assert_eq!(
            analysis.top_window_count,
            usize_field(case, "topWindowCount")?,
            "{name}: topWindowCount"
        );
        assert_eq!(
            analysis.total_counted_lines,
            usize_field(case, "totalCountedLines")?,
            "{name}: totalCountedLines"
        );
        assert_eq!(
            analysis.duplicate_lines,
            usize_field(case, "duplicateLines")?,
            "{name}: duplicateLines"
        );
        assert_eq!(
            analysis.window_fired,
            bool_field(case, "windowFired")?,
            "{name}: windowFired"
        );
        assert_eq!(
            analysis.line_fired,
            bool_field(case, "lineFired")?,
            "{name}: lineFired"
        );
        assert_eq!(
            analysis.short_line_fired,
            bool_field(case, "shortLineFired")?,
            "{name}: shortLineFired"
        );
        assert_eq!(
            detect_degenerate_repetition(input),
            bool_field(case, "detect")?,
            "{name}: detect"
        );
    }
    Ok(())
}

#[test]
fn fixture_exercises_every_detector() -> TestResult {
    let doc: Value = serde_json::from_str(CAPTURE)?;
    let cases = doc["analysis"]
        .as_object()
        .ok_or("fixture `analysis` is not an object")?;
    let fired = |key: &str| cases.values().any(|case| case[key] == Value::Bool(true));
    // A fixture where no detector fires could not catch a detector that never fires in Rust.
    assert!(fired("windowFired"), "no case fires the window detector");
    assert!(fired("lineFired"), "no case fires the line detector");
    assert!(
        fired("shortLineFired"),
        "no case fires the short-line detector"
    );
    Ok(())
}

#[test]
fn sanitize_matches_original_for_every_case() -> TestResult {
    let doc: Value = serde_json::from_str(CAPTURE)?;
    let cases = array(&doc, "sanitize")?;
    if cases.is_empty() {
        return Err("no sanitize cases captured".into());
    }
    for case in cases {
        let name = str_field(case, "name")?;
        let output = sanitize_observation_lines(str_field(case, "input")?);
        assert_eq!(output, str_field(case, "output")?, "{name}");
    }
    Ok(())
}

#[test]
fn strip_matches_original_for_every_case() -> TestResult {
    let doc: Value = serde_json::from_str(CAPTURE)?;
    let cases = array(&doc, "strip")?;
    if cases.is_empty() {
        return Err("no strip cases captured".into());
    }
    for case in cases {
        let input = str_field(case, "input")?;
        let output = strip_ephemeral_anchor_ids(input);
        assert_eq!(output, str_field(case, "output")?, "input {input:?}");
    }
    Ok(())
}
