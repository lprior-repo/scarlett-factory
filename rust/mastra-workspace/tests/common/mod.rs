//! Shared loader for the captured-original fixtures in `parity/`.

use std::error::Error;
use std::path::PathBuf;

use serde_json::Value;

pub type TestResult = Result<(), Box<dyn Error>>;

/// Parse `parity/<name>` (captured from the original JS; see rust/MAP.md).
pub fn fixture(name: &str) -> Result<Value, Box<dyn Error>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("parity")
        .join(name);
    let text = std::fs::read_to_string(&path)?;
    Ok(serde_json::from_str(&text)?)
}

/// A string field of a fixture object.
pub fn str_of<'a>(value: &'a Value, key: &str) -> Result<&'a str, Box<dyn Error>> {
    value[key]
        .as_str()
        .ok_or_else(|| format!("missing string field {key}").into())
}

/// The fixture's array at the top level or under a key.
pub fn array(value: &Value) -> Result<&Vec<Value>, Box<dyn Error>> {
    value
        .as_array()
        .ok_or_else(|| "expected a JSON array".into())
}
