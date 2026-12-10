//! Replays `parity/om/line_terminators.json`, captured from the pinned `@mastra/memory` dist by
//! `parity/om/gen_om_line_terminators.mjs`, against `degenerate` and `observation_groups`. The inputs mix
//! `\n`, `\r`, U+2028, U+2029, BOM, U+0085 and no-break spaces with a seeded fuzz corpus, so any line-start
//! or whitespace semantics that differ from the original fail here.
use std::error::Error;

use mastra_memory::om::degenerate::{
    analyze_degenerate_repetition, detect_degenerate_repetition, sanitize_observation_lines,
    strip_ephemeral_anchor_ids,
};
use mastra_memory::om::observation_groups::{parse_observation_groups, strip_observation_groups};
use serde_json::{Value, json};

const CAPTURE: &str = include_str!("../parity/om/line_terminators.json");

type TestResult = Result<(), Box<dyn Error>>;

fn cases() -> Result<Vec<Value>, serde_json::Error> {
    serde_json::from_str(CAPTURE)
}

fn check(name: &str, input: &str, key: &str, actual: Value, case: &Value) {
    assert_eq!(
        actual, case[key],
        "{name}: {key} mismatch for input {input:?}"
    );
}

#[test]
fn degenerate_matches_original_for_every_case() -> TestResult {
    let cases = cases()?;
    assert!(
        cases.len() >= 300,
        "fixture corpus unexpectedly small: {}",
        cases.len()
    );
    for case in &cases {
        let name = case["name"].as_str().unwrap_or_default();
        let input = case["input"].as_str().ok_or("input is not a string")?;

        let analysis = analyze_degenerate_repetition(input);
        let actual = json!({
            "windowText": analysis.window_text,
            "totalWindows": analysis.total_windows,
            "duplicateWindows": analysis.duplicate_windows,
            "topWindow": analysis.top_window,
            "topWindowCount": analysis.top_window_count,
            "totalCountedLines": analysis.total_counted_lines,
            "duplicateLines": analysis.duplicate_lines,
            "windowFired": analysis.window_fired,
            "lineFired": analysis.line_fired,
            "shortLineFired": analysis.short_line_fired,
        });
        check(name, input, "analysis", actual, case);
        check(
            name,
            input,
            "detect",
            json!(detect_degenerate_repetition(input)),
            case,
        );
        check(
            name,
            input,
            "sanitize",
            json!(sanitize_observation_lines(input)),
            case,
        );
        check(
            name,
            input,
            "anchorStrip",
            json!(strip_ephemeral_anchor_ids(input)),
            case,
        );
    }
    Ok(())
}

#[test]
fn observation_groups_match_original_for_every_case() -> TestResult {
    let cases = cases()?;
    for case in &cases {
        let name = case["name"].as_str().unwrap_or_default();
        let input = case["input"].as_str().ok_or("input is not a string")?;

        check(
            name,
            input,
            "groupStrip",
            json!(strip_observation_groups(input)),
            case,
        );
        let groups: Vec<Value> = parse_observation_groups(input)
            .into_iter()
            .map(|group| {
                json!({
                    "id": group.id,
                    "range": group.range,
                    "kind": group.kind,
                    "content": group.content,
                })
            })
            .collect();
        check(name, input, "groupParse", Value::Array(groups), case);
    }
    Ok(())
}
