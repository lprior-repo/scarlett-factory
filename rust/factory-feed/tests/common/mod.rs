//! Fixture loading and comparison helpers shared by the replay tests.

use std::error::Error;
use std::fs;
use std::path::PathBuf;

use factory_feed::event::Event;
use factory_feed::topic::Scope;
use serde_json::Value;

pub type TestResult = Result<(), Box<dyn Error>>;

/// Reads a JSONL capture from `tests/fixtures`, one record per line.
pub fn load(name: &str) -> Result<Vec<Value>, Box<dyn Error>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    let text = fs::read_to_string(&path)?;
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str::<Value>(line).map_err(Box::<dyn Error>::from))
        .collect()
}

pub fn str_field<'a>(value: &'a Value, key: &str) -> Result<&'a str, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing string field {key}").into())
}

/// A raw wire event as the fixture writes it: `type`, optional `runId`,
/// optional `data` (an explicit `null` is kept as `Some(Null)`).
pub fn raw_event(value: &Value) -> Result<Event, Box<dyn Error>> {
    Ok(Event {
        event_type: str_field(value, "type")?.to_owned(),
        run_id: value
            .get("runId")
            .and_then(Value::as_str)
            .map(str::to_owned),
        data: value.get("data").cloned(),
    })
}

pub fn scope_of(value: &Value) -> Result<Scope, Box<dyn Error>> {
    Ok(Scope {
        org_id: str_field(value, "orgId")?.to_owned(),
        factory_project_id: str_field(value, "factoryProjectId")?.to_owned(),
    })
}

pub fn ensure_eq(name: &str, actual: &Value, expected: &Value) -> TestResult {
    if actual == expected {
        Ok(())
    } else {
        Err(format!("{name}: actual {actual} != expected {expected}").into())
    }
}
