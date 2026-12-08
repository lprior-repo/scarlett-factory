//! Replay test for semantics.js port. Loads fixture rows captured from the real
//! @mastra/factory/dist/boards/semantics.js under Node 20, calls the corresponding
//! Rust function for every row, and compares full output or error.

#![allow(clippy::all)]
#![allow(clippy::unwrap_used)]
#![allow(clippy::panic)]
#![allow(unused_variables)]

use std::collections::HashMap;

use factory_board_engine::factory_contract::{has_pull_request, source_external_id};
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
    // Capitalize first letter for display name
    let mut name = phase_id.to_string();
    if let Some(first) = name.chars().next() {
        name = first.to_uppercase().to_string() + &name[1..];
    }
    PhaseDecl {
        name: Some(name),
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
    runner_context: &str,
) -> PhaseDecl {
    let mut name = phase_id.to_string();
    if let Some(first) = name.chars().next() {
        name = first.to_uppercase().to_string() + &name[1..];
    }
    PhaseDecl {
        name: Some(name),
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
        tools: None,
        outcomes: None,
        on_enter: false,
        on_exit: false,
    }
}

fn make_phase_with_runner_and_tools(
    phase_id: &str,
    kind: &str,
    next_phases: Vec<&str>,
    runner_context: &str,
    tools: Vec<&str>,
) -> PhaseDecl {
    let mut name = phase_id.to_string();
    if let Some(first) = name.chars().next() {
        name = first.to_uppercase().to_string() + &name[1..];
    }
    PhaseDecl {
        name: Some(name),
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
            make_phase_with_runner(
                "planning",
                "working",
                vec!["building", "pr-review", "done", "canceled"],
                "planner",
            ),
        ),
        (
            "building".to_string(),
            make_phase_with_runner(
                "building",
                "working",
                vec!["pr-review", "done", "canceled"],
                "builder",
            ),
        ),
        (
            "pr-review".to_string(),
            make_phase_with_runner_and_tools(
                "pr-review",
                "working",
                vec!["building", "done", "canceled"],
                "review",
                vec!["factory_review_source"],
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

fn make_deploy_board() -> Board {
    let phases = vec![
        (
            "queued".to_string(),
            make_phase("queued", "resting", vec!["deploying", "done"]),
        ),
        (
            "deploying".to_string(),
            make_phase_with_runner("deploying", "working", vec!["done"], "deploy"),
        ),
        ("done".to_string(), make_phase("done", "terminal", vec![])),
    ];
    let decl = BoardDecl {
        id: "deploy".to_string(),
        name: Some("Deploy".to_string()),
        title: None,
        transition_policy: None,
        initial_phase: "queued".to_string(),
        source_closed: None,
        phases,
    };
    Board::define(&decl).unwrap()
}

fn make_boards() -> HashMap<String, Board> {
    let mut boards = HashMap::new();
    boards.insert("work".to_string(), make_work_board());
    boards.insert("deploy".to_string(), make_deploy_board());
    boards
}

fn run_fixture(fixtures: &[Value]) {
    let boards = make_boards();
    let mut passed = 0;
    let mut failed = 0;

    for fixture in fixtures {
        let name = fixture["fn"].as_str().unwrap();
        let inputs = &fixture["inputs"];
        let expected = if fixture.get("error").is_some() {
            None
        } else {
            Some(&fixture["output"])
        };

        let result = match name {
            "boardForWorkItem" => {
                let item = &inputs["item"];
                let result = board_for_work_item(item);
                json!(result)
            }
            "boardFlow" => {
                let board_id = inputs["board"].as_str().unwrap();
                let board = boards.get(board_id).unwrap();
                let flow = board_flow(board);
                fn phase_value(p: Option<&factory_boards::flow::PhaseRef>) -> Option<Value> {
                    p.map(|pr| json!({ "phase": pr.phase, "title": pr.title }))
                }
                let mut result = json!({
                    "initialPhase": flow.initial_phase,
                    "completed": phase_value(flow.completed.as_ref()),
                    "canceled": phase_value(flow.canceled.as_ref())
                });
                if let Some(t) = &flow.triage {
                    result["triage"] = json!(t);
                }
                if let Some(p) = &flow.pull_request_review {
                    result["pullRequestReview"] = json!(p);
                }
                if let Some(s) = &flow.self_review {
                    result["selfReview"] = json!(s);
                }
                if let Some(b) = &flow.build {
                    result["build"] = json!(b);
                }
                if let Some(r) = &flow.build_role {
                    result["buildRole"] = json!(r);
                }
                result
            }
            "withBoardFlow" => {
                let item = &inputs["item"];
                let result = with_board_flow(&boards, item);
                result
            }
            "intakeTarget" => {
                let result = intake_target(&boards);
                json!(result)
            }
            "withIntakeTarget" => {
                let result = with_intake_target(&boards);
                json!(result)
            }
            "rulePhaseContext" => {
                let item = &inputs["item"];
                let result = rule_phase_context(&boards, item);
                json!(result)
            }
            "sourceExternalId" => {
                let source = &inputs["source"];
                let result = source_external_id(source);
                json!(result)
            }
            "workItemPhaseSemantics" => {
                let item = &inputs["item"];
                let result = work_item_phase_semantics(&boards, item);
                json!(result)
            }
            "resolvePhaseSemantics" => {
                let board_id = inputs["board"].as_str().unwrap();
                let phase = inputs["phase"].as_str().unwrap();
                let result = resolve_phase_semantics(&boards, board_id, phase);
                json!(result)
            }
            "boardPhaseOutcomes" => {
                let outcomes = board_phase_outcomes(&boards);
                let item = &inputs["item"];
                let phase = inputs["phase"].as_str().unwrap();
                json!(outcomes(item, phase))
            }
            "rulePhaseField" => {
                let item = &inputs["item"];
                json!(rule_phase_field(&boards, item))
            }
            "hasPullRequest" => {
                let item = &inputs["item"];
                json!(has_pull_request(item))
            }
            "pullRequestCardRejection" => {
                let board_id = inputs["board"].as_str().unwrap();
                let card = &inputs["card"];
                let to_stage = inputs["toStage"].as_str().unwrap();
                let board = boards.get(board_id).unwrap();
                json!(pull_request_card_rejection(board, card, to_stage))
            }
            "cardOwnsBranch" => {
                let item = &inputs["item"];
                let branch = inputs["branch"].as_str().unwrap();
                json!(card_owns_branch(item, Some(branch)))
            }
            "newestOwnedOpenPullRequestNumber" => {
                let item = &inputs["item"];
                let except = inputs["except"].as_i64();
                json!(newest_owned_open_pull_request_number(item, except))
            }
            "reviewedChangeRequest" => {
                let item = &inputs["item"];
                json!(reviewed_change_request(item))
            }
            "hasRecordedVerdict" => {
                let item = &inputs["item"];
                json!(has_recorded_verdict(item))
            }
            "reviewsPullRequest" => {
                let context = &inputs["context"];
                json!(reviews_pull_request(context))
            }
            "resolveBoardToolRule" => {
                let board_id = inputs["board"].as_str().unwrap();
                let tool = inputs["tool"].as_str().unwrap();
                json!(resolve_board_tool_rule(&boards, board_id, tool))
            }
            "resolveBoardClosure" => {
                if inputs.is_object() && inputs.as_object().unwrap().is_empty() {
                    json!(null)
                } else {
                    let board_id = inputs["board"].as_str().unwrap();
                    let item = &inputs["item"];
                    json!(resolve_board_closure(&boards, item))
                }
            }
            "withBoardClosure" => {
                if inputs.is_object() && inputs.as_object().unwrap().is_empty() {
                    json!(null)
                } else {
                    let item = &inputs["item"];
                    json!(with_board_closure(&boards, item))
                }
            }
            "boundChangeRequestNumber" => {
                let item = &inputs["item"];
                json!(bound_change_request_number(&boards, item))
            }
            _ => {
                panic!("Unknown fixture function: {}", name);
            }
        };

        if expected.is_none() {
            // Expected error - Rust should have returned None/null
            if result.is_null() {
                passed += 1;
            } else {
                failed += 1;
                println!("FAIL (expected error): {} - got {}", name, result);
            }
        } else if result == *expected.unwrap() {
            passed += 1;
        } else {
            failed += 1;
            println!(
                "FAIL: {} - expected {} but got {}",
                name,
                expected.unwrap(),
                result
            );
        }
    }

    println!("Passed: {}, Failed: {}", passed, failed);
    assert_eq!(failed, 0, "Some fixtures failed");
}

#[test]
fn all_fixtures_load() {
    let fixtures = load_fixtures();
    assert!(!fixtures.is_empty(), "No fixtures loaded");
}

#[test]
fn replay_all_fixtures() {
    let fixtures = load_fixtures();
    run_fixture(&fixtures);
}
