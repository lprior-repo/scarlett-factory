use scarlett_core::contracts::factory_phase_outcomes::pending_phase_outcome;
use serde::Deserialize;
use serde_json::{Map, Value};

#[derive(Deserialize)]
struct Fixture {
    phases: Map<String, Value>,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    card: Value,
    expected: Value,
}

#[test]
fn matches_shipped_outcome_selection_across_phase_visits() -> Result<(), serde_json::Error> {
    let fixture: Fixture = serde_json::from_str(include_str!("factory_phase_outcomes.json"))?;
    for case in fixture.cases {
        let actual = serde_json::to_value(pending_phase_outcome(&fixture.phases, &case.card))?;
        assert_eq!(actual, case.expected, "{}", case.name);
    }
    Ok(())
}
