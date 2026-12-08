//! Replays `tests/fixtures/intake_routing.jsonl`, captured from the shipped `planEventMove`,
//! `placesNewCards`, `placesArrival` and `closedIssueRuleFacts` over every captured board
//! (`rust/parity/dispatcher-oracle/intake-routing.mjs`).

use std::error::Error;

use factory_board_engine::board_events::RouteEvent;
use factory_board_engine::intake_routes::IntakeRoute;
use factory_boards::Board;
use factory_boards::event_move::{ClosedIssue, EventInput, Fallback, plan_event_move};
use factory_boards::intake_routing::{closed_issue_rule_facts, places_arrival, places_new_cards};
use factory_boards::registry::Registry;
use serde_json::{Map, Value};

mod common;
use common::*;

type TestResult = Result<(), Box<dyn Error>>;

fn registry_from_fixture() -> Result<Registry, Box<dyn Error>> {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/board_original.json"))?;
    let entries = fixture
        .get("boards")
        .and_then(Value::as_array)
        .ok_or("missing boards")?;
    let mut boards = Vec::with_capacity(entries.len());
    for entry in entries {
        let decl = decl_from_json(entry.get("decl").ok_or("missing decl")?)?;
        boards.push(Board::define(&decl)?);
    }
    Ok(Registry::new(boards))
}

fn event_input(record: &Value) -> Result<EventInput, Box<dyn Error>> {
    let input = record.get("input").ok_or("missing input")?;
    let event: RouteEvent = serde_json::from_value(input.get("event").cloned().ok_or("event")?)?;
    let closed_issue = match input.get("closedIssue") {
        None | Some(Value::Null) => None,
        Some(closed) => Some(ClosedIssue {
            phase: optional_string(closed, "phase"),
            has_pull_request: closed
                .get("hasPullRequest")
                .and_then(Value::as_bool)
                .ok_or("hasPullRequest")?,
        }),
    };
    Ok(EventInput {
        event,
        pull_request_trusted: input.get("pullRequestTrusted").and_then(Value::as_bool),
        closed_issue,
    })
}

fn fallback_of(record: &Value) -> Option<Fallback> {
    match record.get("fallback") {
        None | Some(Value::Null) => None,
        Some(fallback) => Some(Fallback {
            stage: optional_string(fallback, "stage"),
        }),
    }
}

fn routes_of(value: &Value) -> Result<Vec<IntakeRoute>, Box<dyn Error>> {
    Ok(serde_json::from_value(value.clone())?)
}

#[test]
/// Every captured event move, skip list and helper answer matches the shipped `dist/boards`.
fn intake_routing_matches_the_shipped_helpers() -> TestResult {
    let registry = registry_from_fixture()?;
    let text = include_str!("fixtures/intake_routing.jsonl");
    let mut plans = 0usize;
    let mut helpers = 0usize;
    for line in text.lines() {
        let record: Value = serde_json::from_str(line)?;
        if let Some(helper) = record.get("helper").and_then(Value::as_str) {
            helpers += 1;
            let expected = record.get("expected").ok_or("missing expected")?;
            match helper {
                "placesNewCards" => {
                    let route: IntakeRoute = serde_json::from_value(record["route"].clone())?;
                    assert_eq!(Value::Bool(places_new_cards(&route)), *expected, "{record}");
                }
                "placesArrival" => {
                    let route: IntakeRoute = serde_json::from_value(record["route"].clone())?;
                    let facts: Map<String, Value> =
                        record["facts"].as_object().cloned().unwrap_or_default();
                    assert_eq!(
                        Value::Bool(places_arrival(&route, &facts)),
                        *expected,
                        "{record}"
                    );
                }
                "closedIssueRuleFacts" => {
                    let closed = match record.get("closedIssue") {
                        None | Some(Value::Null) => None,
                        Some(closed) => Some(closed),
                    };
                    let facts = closed_issue_rule_facts(closed);
                    assert_eq!(Value::Object(facts), *expected, "{record}");
                }
                other => return Err(format!("unknown helper {other}").into()),
            }
            continue;
        }
        plans += 1;
        let routes = routes_of(&record["routes"])?;
        let input = event_input(&record)?;
        let fallback = fallback_of(&record);
        let full = record.get("full").and_then(Value::as_bool).ok_or("full")?;
        let mut skipped = Vec::new();
        let plan = plan_event_move(
            &routes,
            &input,
            &record["item"],
            &registry,
            fallback.as_ref(),
            full,
            &mut skipped,
        )?;
        let expected = record.get("expected").ok_or("missing expected")?;
        assert_eq!(serde_json::to_value(&plan)?, expected["plan"], "{record}");
        assert_eq!(
            serde_json::to_value(&skipped)?,
            expected["skipped"],
            "{record}"
        );
    }
    assert!(plans > 0 && helpers > 0, "fixture graded nothing");
    Ok(())
}
