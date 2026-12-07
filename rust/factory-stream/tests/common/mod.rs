//! Shared helpers for the stream replay tests.

use std::error::Error;

use serde_json::Value;

pub type TestResult = Result<(), Box<dyn Error>>;

/// Loads `tests/fixtures/stream.jsonl`: one captured record per line.
pub fn load_records() -> Result<Vec<Value>, Box<dyn Error>> {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/stream.jsonl"
    ))?;
    text.lines()
        .map(|line| serde_json::from_str(line).map_err(Into::into))
        .collect()
}

/// The captured records of one scenario and session, in capture order.
pub fn session_events(records: &[Value], scenario: &str, session: &str) -> Vec<Value> {
    records
        .iter()
        .filter(|record| record["scenario"] == scenario && record["sessionId"] == session)
        .map(|record| record["event"].clone())
        .collect()
}

pub fn ensure_eq<T: PartialEq + std::fmt::Debug>(
    name: &str,
    actual: &T,
    expected: &T,
) -> TestResult {
    if actual == expected {
        Ok(())
    } else {
        Err(format!("{name}: actual {actual:?} != expected {expected:?}").into())
    }
}
