//! Replays `tests/fixtures/stored_board_original.json`, captured from the installed
//! `dist/boards/stored-board.js` under Node 20 (see `rust/MAP.md`, factory-boards). Each stored
//! definition's compiled board, each refusal message, and each code-behaviour conflict list is
//! compared to the original's output.

use std::collections::HashMap;
use std::error::Error;

use factory_boards::decl::{
    BoardDecl, Callable, EventRulesDecl, ExitToolDecl, Flag, Handler, PhaseDecl, RunnerDecl,
    SourceClosedDecl, ToolRuleDecl,
};
use factory_boards::semantics::board_phase_outcomes;
use factory_boards::{
    Board, StoredBoard, StoredPhase, code_behaviour_conflicts, compile_stored_board,
    merge_code_behaviour,
};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

fn fixture() -> Result<Value, Box<dyn Error>> {
    let text = include_str!("fixtures/stored_board_original.json");
    Ok(serde_json::from_str(text)?)
}

fn opt_str(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}
fn text_of(value: &Value, key: &str) -> Result<String, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("missing string `{key}`").into())
}

fn stored_from_json(value: &Value) -> Result<StoredBoard, Box<dyn Error>> {
    let phases = value
        .get("phases")
        .and_then(Value::as_array)
        .ok_or("missing phases")?
        .iter()
        .map(|phase| {
            let next_phases = match phase.get("nextPhases") {
                None => None,
                Some(list) => Some(
                    list.as_array()
                        .ok_or("nextPhases is not an array")?
                        .iter()
                        .map(|target| {
                            target
                                .as_str()
                                .map(str::to_owned)
                                .ok_or("nextPhases entry is not a string")
                        })
                        .collect::<Result<Vec<_>, _>>()?,
                ),
            };
            let runner = phase.get("runner").map(|runner| RunnerDecl {
                context: opt_str(runner, "context"),
                skill: opt_str(runner, "skill"),
                instructions: opt_str(runner, "instructions"),
                goal: None,
            });
            Ok::<_, Box<dyn Error>>(StoredPhase {
                key: text_of(phase, "key")?,
                position: phase
                    .get("position")
                    .and_then(Value::as_i64)
                    .map(|v| v as i32)
                    .unwrap_or(0),
                name: text_of(phase, "name")?,
                kind: text_of(phase, "kind")?,
                next_phases,
                runner,
                auto_start: phase
                    .get("autoStart")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                exit_tool: phase.get("exitTool").map(|exit| ExitToolDecl {
                    id: opt_str(exit, "id").unwrap_or_default(),
                    auto_approve: exit
                        .get("autoApprove")
                        .and_then(Value::as_bool)
                        .map(Flag::Bool),
                    auto_approve_when: exit.get("autoApproveWhen").cloned(),
                    ..ExitToolDecl::default()
                }),
                ..StoredPhase::default()
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(StoredBoard {
        key: text_of(value, "key")?,
        name: text_of(value, "name")?,
        revision: value
            .get("revision")
            .and_then(Value::as_i64)
            .map(|v| v as i32)
            .unwrap_or(1),
        created_by: value
            .get("createdBy")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| "factory".to_owned()),
        updated_by: value
            .get("updatedBy")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| "factory".to_owned()),
        description: opt_str(value, "description"),
        phases,
    })
}

/// The shape of the original's `project(board)` in the capture script.
fn project(board: &Board) -> Value {
    let phases: Vec<Value> = board
        .phases()
        .iter()
        .map(|phase| {
            let mut entry = json!({
                "key": phase.key,
                "name": phase.name,
                "kind": phase.kind.as_str(),
                "nextPhases": phase.next_phases,
                "autoStart": phase.auto_start,
            });
            if let Some(role) = phase.role()
                && let Some(map) = entry.as_object_mut()
            {
                map.insert("role".to_owned(), json!(role));
            }
            entry
        })
        .collect();
    json!({
        "id": board.id(),
        "name": board.name(),
        "initialPhase": board.initial_phase(),
        "phases": phases,
    })
}

#[test]
fn stored_successes_compile_to_the_original_board() -> TestResult {
    let fixture = fixture()?;
    let cases = fixture["successes"].as_array().ok_or("no successes")?;
    for case in cases {
        let label = text_of(case, "label")?;
        let stored = stored_from_json(&case["input"])?;
        let expected = &case["expected"]["ok"];
        if expected.is_null() {
            return Err(format!("{label}: capture has no success output").into());
        }
        let board = compile_stored_board(&stored, None).map_err(|e| format!("{label}: {e}"))?;
        let actual = project(&board);
        if &actual != expected {
            return Err(format!("{label}: compiled board differs\n{actual}\n{expected}").into());
        }
    }
    Ok(())
}

#[test]
fn stored_board_phase_outcomes_keep_board_scope() -> TestResult {
    let fixture = fixture()?;
    let cases = fixture["successes"].as_array().ok_or("no successes")?;
    let mut boards = HashMap::new();
    for label in ["implicit_next_all_others", "working_auto_start_role"] {
        let case = cases
            .iter()
            .find(|case| case["label"].as_str() == Some(label))
            .ok_or_else(|| format!("missing fixture {label}"))?;
        let stored = stored_from_json(&case["input"])?;
        let board = compile_stored_board(&stored, None).map_err(|e| format!("{label}: {e}"))?;
        let key = board.id().to_owned();
        assert!(
            boards.insert(key, board).is_none(),
            "{label} overlaps a board"
        );
    }
    let outcome_of = board_phase_outcomes(&boards);
    for (board, stage, expected) in [
        ("work", "intake", "queued"),
        ("t2", "intake", "pipeline"),
        ("t2", "q", "queued"),
        ("t2", "w", "pipeline"),
        ("t2", "x", "completed"),
        ("work", "x", "pipeline"),
        ("work", "done", "completed"),
    ] {
        assert_eq!(
            outcome_of(&json!({"board": board}), stage),
            expected,
            "{board}:{stage}"
        );
    }
    Ok(())
}

#[test]
fn stored_exit_tool_condition_survives_compile() -> TestResult {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/exit_tool_auto_approve.json"))?;
    let definition = fixture
        .get("definition")
        .ok_or("fixture needs definition")?;
    let work = definition
        .get("phases")
        .and_then(Value::as_array)
        .and_then(|phases| {
            phases
                .iter()
                .find(|phase| phase.get("key").and_then(Value::as_str) == Some("work"))
        })
        .ok_or("definition needs work phase")?;
    let expected_condition = work
        .get("exitTool")
        .and_then(|exit| exit.get("autoApproveWhen"))
        .ok_or("work phase needs autoApproveWhen")?;
    let stored = stored_from_json(definition)?;
    let board = compile_stored_board(&stored, None)?;
    let exit = board
        .phase("work")
        .and_then(|phase| phase.exit_tool.as_ref())
        .ok_or("compiled work phase needs exit tool")?;
    assert!(exit.auto_approve);
    assert_eq!(exit.auto_approve_when.as_ref(), Some(expected_condition));
    Ok(())
}

#[test]
fn stored_refusals_match_the_original_message() -> TestResult {
    let fixture = fixture()?;
    let cases = fixture["refusals"].as_array().ok_or("no refusals")?;
    for case in cases {
        let label = text_of(case, "label")?;
        let stored = stored_from_json(&case["input"])?;
        let expected = text_of(&case["expected"], "err")?;
        match compile_stored_board(&stored, None) {
            Ok(_) => return Err(format!("{label}: accepted, original refuses: {expected}").into()),
            Err(error) => {
                if error.message() != expected {
                    return Err(format!("{label}: `{}` != `{expected}`", error.message()).into());
                }
            }
        }
    }
    Ok(())
}

#[test]
fn stored_edits_report_the_original_code_conflicts() -> TestResult {
    let fixture = fixture()?;
    let cases = fixture["conflicts"].as_array().ok_or("no conflicts")?;
    for case in cases {
        let label = text_of(case, "label")?;
        let stored = stored_from_json(&case["input"])?;
        let code_json = case.get("code").unwrap_or(&fixture["code"]);
        let code = compile_stored_board(&stored_from_json(code_json)?, None)?;
        let actual = code_behaviour_conflicts(&stored, &code);
        let expected: Vec<String> = case["conflicts"]
            .as_array()
            .ok_or("no conflict list")?
            .iter()
            .map(|entry| {
                entry
                    .as_str()
                    .map(str::to_owned)
                    .ok_or("conflict is not a string")
            })
            .collect::<Result<_, _>>()?;
        if actual != expected {
            return Err(format!("{label}: {actual:?} != {expected:?}").into());
        }
    }
    Ok(())
}

fn merge_capture() -> Result<Value, Box<dyn Error>> {
    let text = include_str!("fixtures/stored_code_original.json");
    Ok(serde_json::from_str(text)?)
}

fn names(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

/// The code board the capture declares: tool rules, event rules, a transition policy and
/// `sourceClosed`.
fn code_board() -> Result<Board, Box<dyn Error>> {
    let phase = |name: &str, kind: &str, next: &[&str]| PhaseDecl {
        name: Some(name.to_owned()),
        kind: kind.to_owned(),
        next_phases: names(next),
        ..PhaseDecl::default()
    };
    let plan = PhaseDecl {
        runner: Some(RunnerDecl {
            context: Some("plan".to_owned()),
            ..RunnerDecl::default()
        }),
        ..phase("Plan", "working", &["done"])
    };
    let declared = BoardDecl {
        id: "code-board".to_owned(),
        name: Some("Code".to_owned()),
        initial_phase: "intake".to_owned(),
        phases: vec![
            (
                "intake".to_owned(),
                phase("Intake", "resting", &["plan", "done", "canceled"]),
            ),
            ("plan".to_owned(), plan),
            ("done".to_owned(), phase("Done", "terminal", &[])),
            ("canceled".to_owned(), phase("Canceled", "terminal", &[])),
        ],
        tools: Some(vec![ToolRuleDecl {
            name: "record_note".to_owned(),
            on_result: Some(Callable::Function),
            unknown_keys: false,
        }]),
        events: Some(vec![EventRulesDecl {
            integration: "github".to_owned(),
            handlers: Some(vec![
                ("issueOpened".to_owned(), Some(Handler::Function)),
                ("pullRequestMerged".to_owned(), Some(Handler::Null)),
            ]),
        }]),
        transition_policy: Some(Callable::Function),
        source_closed: Some(SourceClosedDecl {
            completed: "done".to_owned(),
            canceled: "canceled".to_owned(),
        }),
        ..BoardDecl::default()
    };
    Ok(Board::define(&declared)?)
}

/// `project` plus the code behaviour the merge keeps: tool names, event integrations, the policy
/// flag and `sourceClosed`.
fn project_full(board: &Board) -> Value {
    let mut value = project(board);
    if let Some(map) = value.as_object_mut() {
        let tools: Vec<&String> = board.tools().iter().map(|rule| &rule.name).collect();
        let events: Vec<&String> = board
            .events()
            .iter()
            .map(|rules| &rules.integration)
            .collect();
        map.insert("tools".to_owned(), json!(tools));
        map.insert("events".to_owned(), json!(events));
        map.insert(
            "transitionPolicy".to_owned(),
            json!(board.has_transition_policy()),
        );
        let closed = board.source_closed().map_or(
            Value::Null,
            |closed| json!({"completed": closed.completed, "canceled": closed.canceled}),
        );
        map.insert("sourceClosed".to_owned(), closed);
    }
    value
}

/// A captured error matches on its message alone; a captured success must match exactly.
fn same_outcome(actual: &Value, expected: &Value) -> bool {
    match expected.get("err") {
        Some(err) => actual.get("err") == Some(err),
        None => actual == expected,
    }
}

#[test]
fn merges_match_the_original_code_behaviour() -> TestResult {
    let fixture = merge_capture()?;
    let code = code_board()?;
    for case in fixture["merges"].as_array().ok_or("no merges")? {
        let label = text_of(case, "label")?;
        let row = stored_from_json(&case["row"])?;
        let actual = match merge_code_behaviour(&row, &code) {
            Ok(merged) => json!({"ok": project_full(&merged.board), "problems": merged.problems}),
            Err(error) => json!({"err": error.message()}),
        };
        if !same_outcome(&actual, &case["expected"]) {
            return Err(format!("{label}: {actual}\n{}", case["expected"]).into());
        }
    }
    Ok(())
}

#[test]
fn compiles_with_code_match_the_original() -> TestResult {
    let fixture = merge_capture()?;
    let code = code_board()?;
    for case in fixture["compiles"].as_array().ok_or("no compiles")? {
        let label = text_of(case, "label")?;
        let row = stored_from_json(&case["row"])?;
        let actual = match compile_stored_board(&row, Some(&code)) {
            Ok(board) => json!({"ok": project_full(&board)}),
            Err(error) => json!({"err": error.message()}),
        };
        if !same_outcome(&actual, &case["expected"]) {
            return Err(format!("{label}: {actual}\n{}", case["expected"]).into());
        }
    }
    Ok(())
}
