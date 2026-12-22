use std::error::Error;

use scarlett_core::board_engine::card_facts::CardFactsError;
use scarlett_core::board_engine::intake_routes::IntakeRoute;
use scarlett_core::board_engine::requested_decision::RequestedDecision;
use scarlett_runtime::boards::{compile_stored_board, work_seed_with_triage};
use scarlett_runtime::reconcile_attach::resume::{
    INTAKE_ROUTE_METADATA_KEY, resume_routed_card, route_id_of, route_phase,
};
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/resume_routed.jsonl");

const CARD_BOARD: &str = "work";

type TestResult = Result<(), Box<dyn Error>>;

fn scenario(name: &str) -> Result<Value, Box<dyn Error>> {
    for line in FIXTURE.lines() {
        let value: Value = serde_json::from_str(line)?;
        if value["scenario"] == name {
            return Ok(value);
        }
    }
    Err(format!("no fixture scenario `{name}`").into())
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str, Box<dyn Error>> {
    value[key]
        .as_str()
        .ok_or_else(|| format!("`{key}` is not a string").into())
}

fn routes_of(scenario: &Value) -> Result<Vec<(String, IntakeRoute)>, Box<dyn Error>> {
    let rows = scenario["routes"]
        .as_array()
        .ok_or("routes is not an array")?;
    rows.iter()
        .map(|row| {
            let id = text(row, "id")?.to_owned();
            let route = serde_json::from_value::<IntakeRoute>(row.clone())?;
            Ok((id, route))
        })
        .collect()
}

fn resume(scenario: &Value) -> Result<RequestedDecision, Box<dyn Error>> {
    let decision: RequestedDecision = serde_json::from_value(scenario["decision"].clone())?;
    let existing = &scenario["existing"];
    let routes = routes_of(scenario)?;
    let board = compile_stored_board(&work_seed_with_triage(), None)?;
    let route_id = route_id_of(existing).ok_or("card is not placed by an intake route")?;
    let phase = route_phase(&routes, route_id, CARD_BOARD);
    Ok(resume_routed_card(
        decision, existing, &board, route_id, phase,
    )?)
}

#[test]
fn resumes_routed_card_into_the_route_phase_on_its_board() -> TestResult {
    let fixture = scenario("resume-routed")?;
    let resumed = resume(&fixture)?;
    assert_eq!(resumed.board, text(&fixture["resumed"], "board")?);
    assert_eq!(resumed.stage, text(&fixture["resumed"], "stage")?);
    let route_id = route_id_of(&fixture["existing"]).ok_or("route id")?;
    assert_eq!(
        resumed
            .metadata
            .as_ref()
            .and_then(|m| m.get(INTAKE_ROUTE_METADATA_KEY)),
        Some(&Value::from(route_id))
    );
    Ok(())
}

#[test]
fn resumes_routed_card_at_the_first_phase_once_the_route_is_disabled() -> TestResult {
    let fixture = scenario("resume-routed-disabled")?;
    let resumed = resume(&fixture)?;
    assert_eq!(resumed.board, text(&fixture["resumed"], "board")?);
    assert_eq!(resumed.stage, text(&fixture["resumed"], "stage")?);
    Ok(())
}

#[test]
fn malformed_existing_work_item_sources_propagate_the_card_facts_error() -> TestResult {
    let mut fixture = scenario("resume-routed")?;
    fixture["existing"]["workItem"]["sources"] = serde_json::json!("invalid");
    let decision: RequestedDecision = serde_json::from_value(fixture["decision"].clone())?;
    let existing = &fixture["existing"];
    let routes = routes_of(&fixture)?;
    let board = compile_stored_board(&work_seed_with_triage(), None)?;
    let route_id = route_id_of(existing).ok_or("card is not placed by an intake route")?;
    let phase = route_phase(&routes, route_id, CARD_BOARD);
    assert!(matches!(
        resume_routed_card(decision, existing, &board, route_id, phase),
        Err(CardFactsError::SourcesNotList)
    ));
    Ok(())
}
