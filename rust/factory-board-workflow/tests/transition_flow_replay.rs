//! Replays `boardFlow` as the original JS derived it (`boards/semantics.js`) on the
//! real Work board, a defined board, and a review board with self and pull request review.

use factory_board_workflow::transition::{BoardFlow, TransitionBoard, board_flow};
use serde_json::{Value, json};

const BOARDS: &str = include_str!("fixtures/transition_boards.json");
const EXPECTED: &str = include_str!("fixtures/transition_board_flow.json");

fn flow_json(flow: &BoardFlow) -> Value {
    let phase_ref = |r: &Option<factory_board_workflow::transition::PhaseRef>| {
        r.as_ref()
            .map(|r| json!({ "phase": r.phase, "title": r.title }))
    };
    let mut out = serde_json::Map::new();
    out.insert("initialPhase".into(), json!(flow.initial_phase));
    for (key, value) in [
        ("completed", phase_ref(&flow.completed)),
        ("canceled", phase_ref(&flow.canceled)),
        ("triage", flow.triage.as_ref().map(|s| json!(s))),
        (
            "pullRequestReview",
            flow.pull_request_review.as_ref().map(|s| json!(s)),
        ),
        ("selfReview", flow.self_review.as_ref().map(|s| json!(s))),
        ("build", flow.build.as_ref().map(|s| json!(s))),
        ("buildRole", flow.build_role.as_ref().map(|s| json!(s))),
    ] {
        if let Some(value) = value {
            out.insert(key.into(), value);
        }
    }
    Value::Object(out)
}

fn replay(board_id: &str) -> Result<(Value, Value), String> {
    let boards: Value = serde_json::from_str(BOARDS).map_err(|e| e.to_string())?;
    let expected: Value = serde_json::from_str(EXPECTED).map_err(|e| e.to_string())?;
    let board_json = boards.get(board_id).ok_or(format!("no board {board_id}"))?;
    let board = TransitionBoard::from_json(board_json)?;
    let actual = flow_json(&board_flow(&board));
    let want = expected
        .get(board_id)
        .cloned()
        .ok_or(format!("no flow {board_id}"))?;
    Ok((actual, want))
}

#[test]
fn work_board_flow_matches_js() -> Result<(), String> {
    let (actual, want) = replay("work")?;
    assert_eq!(actual, want);
    Ok(())
}

#[test]
fn defined_board_without_build_matches_js() -> Result<(), String> {
    let (actual, want) = replay("other")?;
    assert_eq!(actual, want);
    Ok(())
}

#[test]
fn review_board_flow_matches_js() -> Result<(), String> {
    let (actual, want) = replay("review")?;
    assert_eq!(actual, want);
    Ok(())
}
