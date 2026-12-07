//! Replays `boards/phase-outcomes.js` `pendingPhaseOutcome` captured from the original (node 20).
//! Selection is the shared `mastra-contracts` implementation; this test pins it to the original.

use std::error::Error;

use mastra_contracts::factory_phase_outcomes::pending_phase_outcome;
use serde_json::Value;

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/phase_outcomes.json");

#[test]
fn pending_phase_outcome_matches_original() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let rows = fixture
        .get("phaseOutcomes")
        .and_then(Value::as_array)
        .ok_or("phaseOutcomes must be an array")?;
    for row in rows {
        let name = row
            .get("name")
            .and_then(Value::as_str)
            .ok_or("missing name")?;
        let boards = row
            .get("boards")
            .and_then(Value::as_object)
            .ok_or("missing boards")?;
        let phases = boards
            .get("work")
            .and_then(Value::as_object)
            .ok_or("missing work board")?;
        let item = row.get("item").ok_or("missing item")?;
        let actual =
            pending_phase_outcome(phases, item).map_or(Ok(Value::Null), serde_json::to_value)?;
        let expected = row.get("expect").ok_or("missing expect")?;
        assert_eq!(&actual, expected, "{name}");
    }
    Ok(())
}
