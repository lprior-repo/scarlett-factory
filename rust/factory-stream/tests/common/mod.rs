//! Shared helpers for the stream replay tests.

use std::error::Error;

use serde_json::Value;

pub type TestResult = Result<(), Box<dyn Error>>;

/// Loads one fixture from `tests/fixtures`: one JSON record per line.
pub fn load_fixture(name: &str) -> Result<Vec<Value>, Box<dyn Error>> {
    let text = std::fs::read_to_string(format!(
        "{}/tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    ))?;
    text.lines()
        .map(|line| serde_json::from_str(line).map_err(Into::into))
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
