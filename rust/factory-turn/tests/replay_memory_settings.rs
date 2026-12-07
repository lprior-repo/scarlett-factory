//! Replays `fixtures/memory_settings.json`, captured from
//! `hydrateSessionMemorySettings`, `hasResolvedOrg` and the default thresholds in
//! `memory-settings-hydration.js` and `org-seed.js`. Each case's final state and
//! count of writes must match the capture exactly.

use std::error::Error;

use factory_turn::FactoryError;
use factory_turn::memory_settings::{
    DEFAULT_OBSERVATION_THRESHOLD, DEFAULT_REFLECTION_THRESHOLD, has_resolved_org,
    hydrate_session_memory_settings,
};
use factory_turn::ports::{SessionState, SourceControl, SourceSession};
use serde_json::{Map, Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/memory_settings.json");

/// A session whose state records how many merges it received.
struct State {
    values: Map<String, Value>,
    merges: usize,
}

impl SessionState for State {
    fn values(&self) -> &Map<String, Value> {
        &self.values
    }

    fn set(&mut self, updates: Vec<(&'static str, Option<Value>)>) -> Result<(), FactoryError> {
        self.merges += 1;
        for (key, value) in updates {
            match value {
                Some(value) => self.values.insert(key.to_owned(), value),
                None => self.values.remove(key),
            };
        }
        Ok(())
    }
}

/// Source control with a canned row (`None` for no row, `Some(None)` for a row
/// whose org is null) or a failing lookup.
struct Sessions {
    row: Option<Option<String>>,
    throws: bool,
}

impl SourceControl for Sessions {
    fn get_by_session_id(&self, _session_id: &str) -> Result<Option<SourceSession>, FactoryError> {
        if self.throws {
            return Err(FactoryError::new("source control lookup failed"));
        }
        Ok(self.row.clone().map(|org_id| SourceSession {
            org_id,
            user_id: "user_1".to_owned(),
            is_private: false,
            factory_project_id: None,
        }))
    }
}

fn object<'a>(value: &'a Value, what: &str) -> Result<&'a Map<String, Value>, Box<dyn Error>> {
    value
        .as_object()
        .ok_or_else(|| format!("{what} is not an object").into())
}

#[test]
fn constants_match_capture() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let constants = &fixture["constants"];
    assert_eq!(
        json!(DEFAULT_OBSERVATION_THRESHOLD),
        constants["DEFAULT_OBSERVATION_THRESHOLD"]
    );
    assert_eq!(
        json!(DEFAULT_REFLECTION_THRESHOLD),
        constants["DEFAULT_REFLECTION_THRESHOLD"]
    );
    Ok(())
}

#[test]
fn has_resolved_org_matches_capture() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let cases = fixture["hasResolvedOrg"]
        .as_array()
        .ok_or("hasResolvedOrg is not an array")?;
    assert!(!cases.is_empty());
    for case in cases {
        let input: Value = case["input"].clone();
        let expected = case["hasResolvedOrg"]
            .as_bool()
            .ok_or("hasResolvedOrg expectation is not a bool")?;
        assert_eq!(has_resolved_org(Some(&input)), expected, "input {input}");
    }
    Ok(())
}

#[test]
fn hydrate_matches_capture() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let cases = fixture["hydrate"]
        .as_array()
        .ok_or("hydrate is not an array")?;
    assert!(!cases.is_empty());
    for case in cases {
        let name = case["name"].as_str().ok_or("case has no name")?;
        let input = &case["input"];
        let initial = object(&input["state"], name)?.clone();
        let throws = input["throws"].as_bool().ok_or("throws is not a bool")?;
        let row = match &input["record"] {
            Value::Object(record) => Some(
                record
                    .get("orgId")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            ),
            _ => None,
        };
        let sessions = Sessions { row, throws };
        let mut session = State {
            values: initial,
            merges: 0,
        };

        let report = hydrate_session_memory_settings("session_1", &mut session, &sessions);

        let expected = object(&case["output"], name)?;
        assert_eq!(&session.values, expected, "final state for {name}");
        let expected_merges = case["setCalls"]
            .as_u64()
            .ok_or("setCalls is not a number")?;
        assert_eq!(
            session.merges as u64, expected_merges,
            "write count for {name}"
        );
        assert_eq!(
            report.warnings.len(),
            usize::from(throws),
            "warnings for {name}"
        );
    }
    Ok(())
}
