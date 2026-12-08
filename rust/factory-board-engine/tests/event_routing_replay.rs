//! Replays `rust/parity/dispatcher-oracle/route-event.mjs` output, captured by executing the shipped
//! `boards/intake-routing.js` helpers, against `event_routing`. Every recorded verdict must agree.

use std::error::Error;

use factory_board_engine::event_routing::{
    is_pull_request_event, routes_handle_event, untrusted_linked_pull_request_event,
    untrusted_pull_request_event,
};
use factory_board_engine::intake_routes::IntakeRoute;
use serde_json::Value;

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/event_routing.jsonl");

fn optional_bool(input: &Value, key: &str) -> Option<bool> {
    input.get(key).and_then(Value::as_bool)
}

#[test]
fn untrusted_pull_request_verdicts_match_shipped_helpers() -> TestResult {
    let mut graded = 0usize;
    for line in FIXTURE.lines() {
        let record: Value = serde_json::from_str(line)?;
        if record["eventRouting"] != "untrusted" {
            continue;
        }
        let input = &record["input"];
        let kind = input["type"].as_str().ok_or("type")?;
        let actor_trusted = optional_bool(input, "actorTrusted");
        let pull_request_trusted = optional_bool(input, "pullRequestTrusted");
        let source_kind = input["sourceKind"].as_str();

        assert_eq!(
            is_pull_request_event(kind),
            record["isPullRequestEvent"]
                .as_bool()
                .ok_or("isPullRequestEvent")?,
            "{record}"
        );
        assert_eq!(
            untrusted_pull_request_event(kind, actor_trusted),
            record["untrustedPullRequest"]
                .as_bool()
                .ok_or("untrustedPullRequest")?,
            "{record}"
        );
        assert_eq!(
            untrusted_linked_pull_request_event(kind, source_kind, pull_request_trusted),
            record["untrustedLinkedPullRequest"]
                .as_bool()
                .ok_or("untrustedLinkedPullRequest")?,
            "{record}"
        );
        graded += 1;
    }
    assert_eq!(graded, 162, "expected every untrusted case replayed");
    Ok(())
}

#[test]
fn routes_handle_event_matches_shipped_helper() -> TestResult {
    let mut graded = 0usize;
    for line in FIXTURE.lines() {
        let record: Value = serde_json::from_str(line)?;
        if record["eventRouting"] != "routes" {
            continue;
        }
        let routes: Vec<IntakeRoute> = serde_json::from_value(record["routes"].clone())?;
        let kind = record["input"]["type"].as_str().ok_or("type")?;
        let board = record["input"]["boardId"].as_str().ok_or("boardId")?;
        assert_eq!(
            routes_handle_event(&routes, kind, board),
            record["routesHandle"].as_bool().ok_or("routesHandle")?,
            "{record}"
        );
        graded += 1;
    }
    assert_eq!(graded, 21, "expected every route case replayed");
    Ok(())
}
