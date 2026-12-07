//! Replays `fixtures/config_capture.jsonl` (captured from the original JS under Node 20) against
//! the Rust `config` and `summary` modules.

use factory_reconcile::config::optional_positive_integer;
use factory_reconcile::summary::{Probe, describe_integrations};
use std::error::Error;

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/config_capture.jsonl");

fn probe_from(value: &serde_json::Value) -> Result<Probe, Box<dyn Error>> {
    match value {
        serde_json::Value::Bool(flag) => Ok(Probe::Resolved(*flag)),
        serde_json::Value::String(text) if text == "absent" => Ok(Probe::Absent),
        serde_json::Value::String(text) if text == "reject" => Ok(Probe::Rejected),
        other => Err(format!("unknown probe fixture value {other}").into()),
    }
}

#[test]
fn optional_positive_integer_matches_js_number_semantics() -> TestResult {
    let mut checked = 0_usize;
    for line in FIXTURE
        .lines()
        .filter(|line| line.contains("\"optional_positive_integer\""))
    {
        let row: serde_json::Value = serde_json::from_str(line)?;
        let input = row.get("input").ok_or("missing input")?;
        let input = match input {
            serde_json::Value::Null => None,
            serde_json::Value::String(text) => Some(text.as_str()),
            other => return Err(format!("unexpected input {other}").into()),
        };
        let expected = match row.get("output").ok_or("missing output")? {
            serde_json::Value::Null => None,
            value => Some(value.as_u64().ok_or("output is not an integer")?),
        };
        assert_eq!(
            optional_positive_integer(input),
            expected,
            "input {input:?}"
        );
        checked += 1;
    }
    assert!(
        checked >= 40,
        "expected full fixture coverage, got {checked}"
    );
    Ok(())
}

#[test]
fn describe_integrations_matches_js_summary() -> TestResult {
    let mut checked = 0_usize;
    for line in FIXTURE.lines().filter(|line| line.contains("\"describe\"")) {
        let row: serde_json::Value = serde_json::from_str(line)?;
        let entries = row
            .get("integrations")
            .and_then(serde_json::Value::as_array)
            .ok_or("missing integrations")?;
        let mut owned = Vec::new();
        for entry in entries {
            let id = entry
                .get("id")
                .and_then(serde_json::Value::as_str)
                .ok_or("missing id")?;
            let probe = probe_from(entry.get("probe").ok_or("missing probe")?)?;
            owned.push((id.to_owned(), probe));
        }
        let view: Vec<(&str, Probe)> = owned
            .iter()
            .map(|(id, probe)| (id.as_str(), *probe))
            .collect();
        let expected = match row.get("output").ok_or("missing output")? {
            serde_json::Value::Null => None,
            value => Some(value.as_str().ok_or("output is not a string")?.to_owned()),
        };
        assert_eq!(
            describe_integrations(&view),
            expected,
            "integrations {owned:?}"
        );
        checked += 1;
    }
    assert!(checked >= 10, "expected all describe cases, got {checked}");
    Ok(())
}
