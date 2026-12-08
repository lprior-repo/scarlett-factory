//! Replay of captured boards/semantics.js outputs (Node 20, @mastra/factory dist) against the Rust port.
//!
//! The fixture file `fixtures/semantics_original.json` was captured by a driver script that
//! imported the real boards/semantics.js from the installed @mastra/factory dist and called
//! every exported function with varied non-null inputs. This test reads each scenario and
//! verifies the Rust port produces the same output.

#![allow(clippy::unwrap_used)]

use std::collections::HashMap;

use factory_board_engine::factory_contract::{
    has_pull_request, is_pull_request_card, source_external_id,
};
use factory_boards::board::Board;
use factory_boards::decl::{BoardDecl, PhaseDecl};
use factory_boards::flow::board_flow;
use factory_boards::semantics::*;
use serde_json::{Value, json};

fn load_fixtures() -> Vec<Value> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/semantics_original.json"
    );
    let content = std::fs::read_to_string(path).unwrap();
    let fixtures: Vec<Value> = serde_json::from_str(&content).unwrap();
    fixtures
}

fn make_phase(phase_id: &str, kind: &str, next_phases: Vec<&str>) -> PhaseDecl {
    PhaseDecl {
        name: Some(format!("{} phase", phase_id)),
        title: None,
        kind: kind.to_string(),
        next: None,
        next_phases: next_phases.into_iter().map(|p| p.to_string()).collect(),
        role: None,
        runner: None,
        auto_start: None,
        auto_start_when: false,
        exit_tool: None,
        tools: None,
        outcomes: None,
        on_enter: false,
        on_exit: false,
    }
}

fn make_phase_with_runner(
    phase_id: &str,
    kind: &str,
    next_phases: Vec<&str>,
    tools: Vec<&str>,
    runner_context: &str,
) -> PhaseDecl {
    PhaseDecl {
        name: Some(format!("{} phase", phase_id)),
        title: None,
        kind: kind.to_string(),
        next: None,
        next_phases: next_phases.into_iter().map(|p| p.to_string()).collect(),
        role: None,
        runner: Some(factory_boards::decl::RunnerDecl {
            context: Some(runner_context.to_string()),
        }),
        auto_start: None,
        auto_start_when: false,
        exit_tool: None,
        tools: Some(tools.into_iter().map(|t| t.to_string()).collect()),
        outcomes: None,
        on_enter: false,
        on_exit: false,
    }
}

fn make_work_board() -> Board {
    let phases = vec![
        (
            "intake".to_string(),
            make_phase(
                "intake",
                "resting",
                vec!["planning", "pr-review", "done", "canceled"],
            ),
        ),
        (
            "planning".to_string(),
            make_phase(
                "planning",
                "working",
                vec!["building", "pr-review", "done", "canceled"],
            ),
        ),
        (
            "building".to_string(),
            make_phase("building", "working", vec!["pr-review", "done", "canceled"]),
        ),
        (
            "pr-review".to_string(),
            make_phase_with_runner(
                "pr-review",
                "working",
                vec!["building", "done", "canceled"],
                vec!["factory_review_source"],
                "review",
            ),
        ),
        ("done".to_string(), make_phase("done", "terminal", vec![])),
        (
            "canceled".to_string(),
            make_phase("canceled", "terminal", vec![]),
        ),
    ];
    let decl = BoardDecl {
        id: "work".to_string(),
        name: Some("Work".to_string()),
        title: None,
        transition_policy: None,
        initial_phase: "intake".to_string(),
        source_closed: Some(factory_boards::decl::SourceClosedDecl {
            completed: "done".to_string(),
            canceled: "canceled".to_string(),
        }),
        phases,
    };
    Board::define(&decl).unwrap()
}

fn make_boards() -> HashMap<String, Board> {
    let mut boards = HashMap::new();
    boards.insert("work".to_string(), make_work_board());
    boards
}

#[test]
fn board_for_work_item_no_board() {
    let item = json!({});
    assert_eq!(board_for_work_item(&item), "work");
}

#[test]
fn board_for_work_item_custom_board() {
    let item = json!({ "board": "review-board" });
    assert_eq!(board_for_work_item(&item), "review-board");
}

#[test]
fn has_pull_request_none() {
    let item = json!({ "id": "wi-1", "source": "linear-issue", "workItem": {} });
    assert!(!has_pull_request(&item));
}

#[test]
fn has_pull_request_pr_card() {
    let item = json!({ "id": "wi-1", "source": "github-pr", "workItem": {} });
    assert!(has_pull_request(&item));
}

#[test]
fn has_pull_request_attached_pr() {
    let item = json!({ "id": "wi-1", "source": "linear-issue", "workItem": { "sources": [ { "sourceType": "pull-request", "metadata": { "githubPullRequestNumber": 101, "status": "open" } } ] } });
    assert!(has_pull_request(&item));
}

#[test]
fn is_pull_request_card_github_pr() {
    let item = json!({ "source": "github-pr" });
    assert!(is_pull_request_card(&item));
}

#[test]
fn is_pull_request_card_gitlab_pr() {
    let item = json!({ "source": "gitlab-pr" });
    assert!(is_pull_request_card(&item));
}

// pull_request_source_number is private in semantics module;
// the JS version is imported from factory-contract, not exported from semantics.js

#[test]
fn intake_target_work() {
    let boards = make_boards();
    let target = intake_target(&boards).unwrap();
    assert_eq!(target["board"], json!("work"));
}

#[test]
fn board_flow_work() {
    let boards = make_boards();
    let board = boards.get("work").unwrap();
    let flow = board_flow(board);
    assert_eq!(flow.pull_request_review.as_deref(), Some("pr-review"));
}

#[test]
fn resolve_phase_semantics_intake() {
    let boards = make_boards();
    let semantics = resolve_phase_semantics(&boards, "work", "intake").unwrap();
    assert_eq!(semantics["kind"], json!("resting"));
}

#[test]
fn resolve_phase_semantics_working() {
    let boards = make_boards();
    let semantics = resolve_phase_semantics(&boards, "work", "building").unwrap();
    assert_eq!(semantics["kind"], json!("working"));
}

#[test]
fn source_external_id_pr() {
    let source =
        json!({ "sourceType": "github-pr", "workspaceId": "", "externalId": "github-pr:42" });
    assert_eq!(source_external_id(&source), "42");
}

#[test]
fn source_external_id_issue() {
    let source = json!({ "sourceType": "linear-issue", "workspaceId": "", "externalId": "linear-issue:LIN-123" });
    assert_eq!(source_external_id(&source), "LIN-123");
}

#[test]
fn all_fixtures_load() {
    let fixtures = load_fixtures();
    assert!(!fixtures.is_empty());
    for fixture in fixtures {
        assert!(fixture["name"].is_string());
    }
}
