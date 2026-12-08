#![allow(clippy::unwrap_used)]
#![allow(clippy::panic)]
#![allow(clippy::unnecessary_unwrap)]
#![allow(clippy::vec_init_then_push)]
//! Replays `pullRequestCardRejection` captured from the original (Node 20) against
//! the Rust port. Each case is a board, a card shape, a target phase, and whether
//! the move is valid.

use std::error::Error;

use factory_board_workflow::transition::board::{Phase, PhaseKind, TransitionBoard};
use factory_board_workflow::transition::pr_rejection::{CardShape, pull_request_card_rejection};
use serde_json::Value;

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/pr_rejection.json");

fn test_board() -> TransitionBoard {
    let mut phases = Vec::new();
    phases.push((
        "intake".to_owned(),
        Phase {
            kind: PhaseKind::Resting,
            name: "Intake".to_owned(),
            context: None,
            tools: vec![],
            exit_tool: None,
            exit_tool_auto_approve: false,
            exit_tool_auto_approve_when: None,
            skill: None,
            instructions: None,
            goal: None,
        },
    ));
    phases.push((
        "planning".to_owned(),
        Phase {
            kind: PhaseKind::Working,
            name: "Planning".to_owned(),
            context: Some("agent".to_owned()),
            tools: vec![],
            exit_tool: Some("submit_plan".to_owned()),
            exit_tool_auto_approve: false,
            exit_tool_auto_approve_when: None,
            skill: Some("factory-plan".to_owned()),
            instructions: None,
            goal: None,
        },
    ));
    phases.push((
        "execute".to_owned(),
        Phase {
            kind: PhaseKind::Working,
            name: "Execute".to_owned(),
            context: Some("agent".to_owned()),
            tools: vec![],
            exit_tool: Some("report_complete".to_owned()),
            exit_tool_auto_approve: false,
            exit_tool_auto_approve_when: None,
            skill: Some("factory-execute".to_owned()),
            instructions: None,
            goal: None,
        },
    ));
    phases.push((
        "pr-review".to_owned(),
        Phase {
            kind: PhaseKind::Working,
            name: "PR Review".to_owned(),
            context: Some("review".to_owned()),
            tools: vec!["factory_review_source".to_owned()],
            exit_tool: None,
            exit_tool_auto_approve: false,
            exit_tool_auto_approve_when: None,
            skill: Some("factory-review".to_owned()),
            instructions: None,
            goal: None,
        },
    ));
    phases.push((
        "done".to_owned(),
        Phase {
            kind: PhaseKind::Terminal,
            name: "Done".to_owned(),
            context: None,
            tools: vec![],
            exit_tool: None,
            exit_tool_auto_approve: false,
            exit_tool_auto_approve_when: None,
            skill: None,
            instructions: None,
            goal: None,
        },
    ));
    TransitionBoard {
        id: "work".to_owned(),
        name: "Work".to_owned(),
        initial_phase: "intake".to_owned(),
        phases,
        source_closed: None,
        transitions: Vec::new(),
    }
}

#[test]
fn pr_rejection_matches_original() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let scenarios = fixture
        .get("scenarios")
        .and_then(Value::as_array)
        .ok_or("scenarios must be an array")?;
    let board = test_board();
    let mut failures = Vec::new();
    for (index, scenario) in scenarios.iter().enumerate() {
        let has_pr = scenario
            .get("has_pull_request")
            .and_then(Value::as_bool)
            .ok_or("has_pull_request must be a bool")?;
        let standalone = scenario
            .get("standalone_pull_request")
            .and_then(Value::as_bool)
            .ok_or("standalone_pull_request must be a bool")?;
        let to_stage = scenario
            .get("to_stage")
            .and_then(Value::as_str)
            .ok_or("to_stage must be a string")?;
        let expected_rejected = scenario
            .get("rejected")
            .and_then(Value::as_bool)
            .ok_or("rejected must be a bool")?;
        let card = CardShape {
            standalone_pull_request: standalone,
            has_pull_request: has_pr,
        };
        let actual = pull_request_card_rejection(&board, card, to_stage);
        let actual_rejected = actual.is_some();
        if actual_rejected != expected_rejected {
            failures.push(format!(
                "case {index} ({:?}): expected rejected={}, got rejected={}",
                scenario.get("name"),
                expected_rejected,
                actual_rejected
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
    Ok(())
}
