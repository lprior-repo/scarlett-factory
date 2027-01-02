use super::semantics_vectors::load;
use std::collections::HashMap;

use scarlett_core::board_engine::factory_contract::{has_pull_request, source_external_id};
use scarlett_runtime::boards::board::Board;
use scarlett_runtime::boards::decl::{BoardDecl, Callable, PhaseDecl, ToolRuleDecl};
use scarlett_runtime::boards::flow::board_flow;
use scarlett_runtime::boards::semantics::{
    awaits_acceptance, board_event_handlers, board_for_work_item, board_phase_outcomes,
    bound_change_request_number, card_board_flow, card_owns_branch, event_board_id, intake_target,
    is_pull_request_review_phase, is_terminal_work_item, newest_owned_open_pull_request_number,
    pull_request_card_rejection, resolve_board_closure, resolve_board_tool_rule,
    resolve_phase_semantics, reviewed_change_request, reviews_pull_request, rule_phase_context,
    rule_phase_field, with_board_closure, with_board_flow, with_intake_target,
    work_item_phase_semantics,
};
use serde_json::{Map, Value, json};

#[test]
fn improvement_station_selects_skill_writer() {
    let declaration = BoardDecl {
        id: "work".into(),
        name: Some("Work".into()),
        initial_phase: "intake".into(),
        phases: vec![
            ("intake".into(), make_phase("Intake", "resting", vec!["improvement"])),
            ("improvement".into(), make_phase("Improvement", "working", vec!["done"])),
            ("done".into(), make_phase("Done", "terminal", vec![])),
        ],
        ..Default::default()
    };
    let board = Board::define(&declaration).expect("improvement board");
    assert_eq!(board.phase("improvement").and_then(|phase| phase.runner.as_ref()).and_then(|runner| runner.skill.as_deref()), Some("skill-writer"));
}

#[test]
fn gate_station_selects_and_protects_its_skill() {
    let mut declaration = BoardDecl {
        id: "work".into(),
        name: Some("Work".into()),
        initial_phase: "intake".into(),
        phases: vec![
            ("intake".into(), make_phase("Intake", "resting", vec!["gate"])),
            ("gate".into(), make_phase("Gate", "working", vec!["done"])),
            ("done".into(), make_phase("Done", "terminal", vec![])),
        ],
        ..Default::default()
    };
    let board = Board::define(&declaration).expect("gate board");
    assert_eq!(board.phase("gate").and_then(|phase| phase.runner.as_ref()).and_then(|runner| runner.skill.as_deref()), Some("test-reviewer"));
    declaration.phases[1].1.runner = Some(scarlett_runtime::boards::decl::RunnerDecl {
        skill: Some("other".into()),
        ..Default::default()
    });
    assert!(Board::define(&declaration).is_err());
}

#[test]
fn contract_station_selects_and_protects_its_skill() {
    let mut contract = make_phase("Contract", "working", vec!["done"]);
    let mut declaration = BoardDecl {
        id: "work".into(),
        name: Some("Work".into()),
        initial_phase: "intake".into(),
        phases: vec![
            ("intake".into(), make_phase("Intake", "resting", vec!["contract"])),
            ("contract".into(), contract.clone()),
            ("done".into(), make_phase("Done", "terminal", vec![])),
        ],
        ..Default::default()
    };
    let board = Board::define(&declaration).expect("contract board");
    assert_eq!(board.phase("contract").and_then(|phase| phase.runner.as_ref()).and_then(|runner| runner.skill.as_deref()), Some("rust-contract"));
    contract.runner = Some(scarlett_runtime::boards::decl::RunnerDecl {
        skill: Some("other".into()),
        ..Default::default()
    });
    declaration.phases[1].1 = contract;
    assert!(Board::define(&declaration).is_err());
}

fn load_fixtures() -> Vec<Value> {
    load()
}

fn make_phase(name: &str, kind: &str, next_phases: Vec<&str>) -> PhaseDecl {
    let tools = if kind == "working" {
        Some(vec![])
    } else {
        None
    };
    PhaseDecl {
        name: Some(name.to_string()),
        description: None,
        title: None,
        kind: kind.to_string(),
        next: None,
        next_phases: next_phases.into_iter().map(|p| p.to_string()).collect(),
        role: None,
        runner: None,
        auto_start: None,
        auto_start_when: None,
        exit_tool: None,
        tools,
        outcomes: None,
        on_enter: false,
        on_exit: false,
    }
}

fn make_phase_with_runner(
    name: &str,
    kind: &str,
    next_phases: Vec<&str>,
    runner_context: &str,
) -> PhaseDecl {
    PhaseDecl {
        name: Some(name.to_string()),
        description: None,
        title: None,
        kind: kind.to_string(),
        next: None,
        next_phases: next_phases.into_iter().map(|p| p.to_string()).collect(),
        role: Some(runner_context.to_string()),
        runner: None,
        auto_start: None,
        auto_start_when: None,
        exit_tool: None,
        tools: Some(vec![]),
        outcomes: None,
        on_enter: false,
        on_exit: false,
    }
}

fn make_phase_with_runner_and_tools(
    name: &str,
    kind: &str,
    next_phases: Vec<&str>,
    runner_context: &str,
    tools: Vec<&str>,
) -> PhaseDecl {
    PhaseDecl {
        name: Some(name.to_string()),
        description: None,
        title: None,
        kind: kind.to_string(),
        next: None,
        next_phases: next_phases.into_iter().map(|p| p.to_string()).collect(),
        role: Some(runner_context.to_string()),
        runner: None,
        auto_start: None,
        auto_start_when: None,
        exit_tool: None,
        tools: Some(tools.into_iter().map(|t| t.to_string()).collect()),
        outcomes: None,
        on_enter: false,
        on_exit: false,
    }
}

fn make_work_board() -> Result<Board, String> {
    let phases = vec![
        (
            "intake".to_string(),
            make_phase(
                "Intake",
                "resting",
                vec!["planning", "pr-review", "done", "canceled"],
            ),
        ),
        (
            "planning".to_string(),
            make_phase_with_runner_and_tools(
                "Planning",
                "working",
                vec!["building", "pr-review", "done", "canceled"],
                "planner",
                vec![],
            ),
        ),
        (
            "building".to_string(),
            make_phase_with_runner_and_tools(
                "Building",
                "working",
                vec!["pr-review", "done", "canceled"],
                "builder",
                vec![],
            ),
        ),
        (
            "pr-review".to_string(),
            make_phase_with_runner_and_tools(
                "PR review",
                "working",
                vec!["building", "done", "canceled"],
                "review",
                vec!["factory_review_source", "factory_record_review_verdict"],
            ),
        ),
        ("done".to_string(), make_phase("Done", "terminal", vec![])),
        (
            "canceled".to_string(),
            make_phase("Canceled", "terminal", vec![]),
        ),
    ];
    define_board(BoardDecl {
        description: None,
        events: None,
        id: "work".to_string(),
        name: Some("work".to_string()),
        title: None,
        transition_policy: None,
        initial_phase: "intake".to_string(),
        source_closed: Some(scarlett_runtime::boards::decl::SourceClosedDecl {
            completed: "done".to_string(),
            canceled: "canceled".to_string(),
        }),
        phases,
        tools: None,
    })
}

fn define_board(decl: BoardDecl) -> Result<Board, String> {
    Board::define(&decl).map_err(|err| format!("fixture board {} must define: {err:?}", decl.id))
}

fn make_deploy_board() -> Result<Board, String> {
    let phases = vec![
        (
            "queued".to_string(),
            make_phase("Queued", "resting", vec!["deploying", "done"]),
        ),
        (
            "deploying".to_string(),
            make_phase_with_runner("Deploying", "working", vec!["done", "canceled"], "deploy"),
        ),
        ("done".to_string(), make_phase("Done", "terminal", vec![])),
        (
            "canceled".to_string(),
            make_phase("Canceled", "terminal", vec![]),
        ),
    ];
    define_board(BoardDecl {
        description: None,
        events: None,
        id: "deploy".to_string(),
        name: Some("deploy".to_string()),
        title: None,
        transition_policy: None,
        initial_phase: "queued".to_string(),
        source_closed: Some(scarlett_runtime::boards::decl::SourceClosedDecl {
            completed: "done".to_string(),
            canceled: "canceled".to_string(),
        }),
        phases,
        tools: None,
    })
}

fn make_tooled_board() -> Result<Board, String> {
    let phases = vec![
        (
            "intake".to_string(),
            make_phase("Intake", "resting", vec!["work", "done"]),
        ),
        (
            "work".to_string(),
            make_phase_with_runner("Work", "working", vec!["done"], "work"),
        ),
        ("done".to_string(), make_phase("Done", "terminal", vec![])),
    ];
    let tool_rule = |name: &str| ToolRuleDecl {
        name: name.to_string(),
        unknown_keys: false,
        on_result: Some(Callable::Function),
    };
    define_board(BoardDecl {
        description: None,
        events: None,
        id: "tooled".to_string(),
        name: Some("tooled".to_string()),
        initial_phase: "intake".to_string(),
        phases,
        tools: Some(vec![tool_rule("factory_plan"), tool_rule("factory_review")]),
        ..BoardDecl::default()
    })
}

const FUNCTION_MARKER: &str = "[function onResult]";

type Boards = HashMap<String, Board>;

fn field<'a>(inputs: &'a Value, key: &str, label: &str) -> Result<&'a str, String> {
    inputs[key]
        .as_str()
        .ok_or_else(|| format!("FAIL (missing {key}): {label}"))
}

fn board_arg<'a>(boards: &'a Boards, inputs: &Value, label: &str) -> Result<&'a Board, String> {
    let board_id = field(inputs, "boardId", label)?;
    boards
        .get(board_id)
        .ok_or_else(|| format!("FAIL (missing board): {label}"))
}

fn eval_board_flow(inputs: &Value, boards: &Boards) -> Result<Value, String> {
    let board = board_arg(boards, inputs, "boardFlow")?;
    let result = board_flow(board);
    let mut map = Map::new();
    map.insert("initialPhase".to_string(), json!(result.initial_phase));
    if let Some(t) = &result.triage {
        map.insert("triage".to_string(), json!(t));
    }
    if let Some(p) = &result.pull_request_review {
        map.insert("pullRequestReview".to_string(), json!(p));
    }
    if let Some(s) = &result.self_review {
        map.insert("selfReview".to_string(), json!(s));
    }
    if let Some(b) = &result.build {
        map.insert("build".to_string(), json!(b));
    }
    if let Some(r) = &result.build_role {
        map.insert("buildRole".to_string(), json!(r));
    }
    if let Some(c) = &result.completed {
        map.insert(
            "completed".to_string(),
            json!({ "phase": c.phase, "title": c.title }),
        );
    }
    if let Some(c) = &result.canceled {
        map.insert(
            "canceled".to_string(),
            json!({ "phase": c.phase, "title": c.title }),
        );
    }
    Ok(json!(map))
}

fn eval_pull_request_rejection(inputs: &Value, boards: &Boards) -> Result<Value, String> {
    let label = "pullRequestCardRejection";
    let board = board_arg(boards, inputs, label)?;
    let to_stage = field(inputs, "toStage", label)?;
    Ok(json!(pull_request_card_rejection(
        board,
        &inputs["card"],
        to_stage
    )))
}

fn eval_row(name: &str, inputs: &Value, boards: &Boards) -> Result<Value, String> {
    match name {
        "awaitsAcceptance" => {
            let stage = field(inputs, "stage", name)?;
            Ok(json!(awaits_acceptance(boards.get("work"), stage)))
        }
        "boardEventHandlers" => {
            let board_id = field(inputs, "boardId", name)?;
            let integration = field(inputs, "integration", name)?;
            Ok(json!(board_event_handlers(
                boards,
                Some(board_id),
                integration
            )))
        }
        "boardFlow" => eval_board_flow(inputs, boards),
        "boardForWorkItem" => Ok(json!(board_for_work_item(&inputs["item"]))),
        "boardPhaseOutcomes" => {
            let outcomes = board_phase_outcomes(boards);
            let stage = field(inputs, "stage", name)?;
            Ok(json!(outcomes(&inputs["item"], stage)))
        }
        "boundChangeRequestNumber" => {
            Ok(json!(bound_change_request_number(boards, &inputs["item"])))
        }
        "cardBoardFlow" => Ok(card_board_flow(boards, &inputs["item"])),
        "cardOwnsBranch" => Ok(json!(card_owns_branch(
            &inputs["item"],
            inputs["branch"].as_str()
        ))),
        "eventBoardId" => Ok(json!(event_board_id(&inputs["context"]))),
        "hasPullRequest" => Ok(json!(has_pull_request(&inputs["item"]))),
        "hasRecordedVerdict" => Ok(json!(
            scarlett_runtime::boards::semantics::has_recorded_verdict(&inputs["item"])
        )),
        "intakeTarget" => Ok(json!(intake_target(boards))),
        "isPullRequestReviewPhase" => {
            let stage = field(inputs, "stage", name)?;
            Ok(json!(is_pull_request_review_phase(
                boards.get("work"),
                stage
            )))
        }
        "isTerminalWorkItem" => Ok(json!(is_terminal_work_item(boards, &inputs["item"]))),
        "newestOwnedOpenPullRequestNumber" => {
            let except = inputs["except"].as_i64();
            Ok(json!(newest_owned_open_pull_request_number(
                &inputs["item"],
                except
            )))
        }
        "pullRequestCardRejection" => eval_pull_request_rejection(inputs, boards),
        _ => eval_rule_row(name, inputs, boards),
    }
}

fn eval_rule_row(name: &str, inputs: &Value, boards: &Boards) -> Result<Value, String> {
    match name {
        "resolveBoardClosure" => Ok(json!(resolve_board_closure(boards, &inputs["item"]))),
        "resolveBoardToolRule" => {
            let board_id = field(inputs, "boardId", name)?;
            let tool = field(inputs, "tool", name)?;
            Ok(json!(
                resolve_board_tool_rule(boards, board_id, tool).map(|_| FUNCTION_MARKER)
            ))
        }
        "resolvePhaseSemantics" => {
            let board_id = field(inputs, "boardId", name)?;
            let phase = field(inputs, "phase", name)?;
            Ok(json!(resolve_phase_semantics(boards, board_id, phase)))
        }
        "reviewedChangeRequest" => Ok(json!(reviewed_change_request(&inputs["item"]))),
        "reviewsPullRequest" => Ok(json!(reviews_pull_request(&inputs["context"]))),
        "rulePhaseContext" => Ok(json!(rule_phase_context(boards, &inputs["item"]))),
        "rulePhaseField" => Ok(rule_phase_field(boards, &inputs["item"])),
        "sourceExternalId" => Ok(json!(source_external_id(&inputs["source"]))),
        "withBoardClosure" => Ok(with_board_closure(boards, &inputs["item"])),
        "withBoardFlow" => Ok(with_board_flow(boards, &inputs["item"])),
        "withIntakeTarget" => Ok(with_intake_target(boards)),
        "workItemPhaseSemantics" => Ok(json!(work_item_phase_semantics(boards, &inputs["item"]))),
        _ => Err(format!("FAIL (unknown fn): {name}")),
    }
}

fn judge(name: &str, result: &Value, expected: Option<&Value>, expects_error: bool) -> bool {
    if expects_error {
        if !result.is_null() {
            println!("FAIL (expected error): {name} - got {result}");
            return false;
        }
        return true;
    }
    match (expected, result.is_null()) {
        (None, false) => {
            println!("FAIL (unexpected output): {name} - got {result}");
            false
        }
        (Some(_), true) => {
            println!("FAIL (expected output): {name} - got null");
            false
        }
        (_, true) => true,
        (Some(exp), false) => {
            let same = exp == result;
            if !same {
                println!("FAIL: {name} - expected {exp} but got {result}");
            }
            same
        }
    }
}

fn replay_row(fixture: &Value, boards: &Boards) -> bool {
    let Some(name) = fixture["fn"].as_str() else {
        println!("FAIL (missing fn field)");
        return false;
    };
    let expected = fixture.get("output").filter(|v| !v.is_null());
    let expects_error = fixture.get("error").is_some();
    match eval_row(name, &fixture["inputs"], boards) {
        Ok(result) => judge(name, &result, expected, expects_error),
        Err(msg) => {
            println!("{msg}");
            false
        }
    }
}

const EXPECTED_FNS: [&str; 28] = [
    "awaitsAcceptance",
    "boardEventHandlers",
    "boardFlow",
    "boardForWorkItem",
    "boardPhaseOutcomes",
    "boundChangeRequestNumber",
    "cardBoardFlow",
    "cardOwnsBranch",
    "eventBoardId",
    "hasPullRequest",
    "hasRecordedVerdict",
    "intakeTarget",
    "isPullRequestReviewPhase",
    "isTerminalWorkItem",
    "newestOwnedOpenPullRequestNumber",
    "pullRequestCardRejection",
    "resolveBoardClosure",
    "resolveBoardToolRule",
    "resolvePhaseSemantics",
    "reviewedChangeRequest",
    "reviewsPullRequest",
    "rulePhaseContext",
    "rulePhaseField",
    "sourceExternalId",
    "withBoardClosure",
    "withBoardFlow",
    "withIntakeTarget",
    "workItemPhaseSemantics",
];

fn check_fn_coverage(fixtures: &[Value]) -> Result<(), String> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for name in fixtures.iter().filter_map(|f| f["fn"].as_str()) {
        *counts.entry(name).or_insert(0) += 1;
    }
    for name in EXPECTED_FNS {
        let count = counts.get(name).copied().unwrap_or(0);
        if count < 8 {
            return Err(format!(
                "Function {name} has only {count} rows (expected >=8)"
            ));
        }
    }
    Ok(())
}

fn run_fixture(fixtures: &[Value]) -> Result<(), String> {
    let mut boards = Boards::new();
    boards.insert("work".to_string(), make_work_board()?);
    boards.insert("deploy".to_string(), make_deploy_board()?);
    boards.insert("tooled".to_string(), make_tooled_board()?);
    let failed = fixtures.iter().filter(|f| !replay_row(f, &boards)).count();
    let passed = fixtures.len() - failed;
    println!("Passed: {passed}, Failed: {failed}");
    check_fn_coverage(fixtures)?;
    if failed == 0 {
        Ok(())
    } else {
        Err(format!("{failed} fixture rows failed"))
    }
}

#[test]
fn all_fixtures_load() {
    let fixtures = load_fixtures();
    assert!(!fixtures.is_empty(), "No fixtures loaded");
}

#[test]
fn replay_all_fixtures() -> Result<(), String> {
    let fixtures = load_fixtures();
    run_fixture(&fixtures)
}
