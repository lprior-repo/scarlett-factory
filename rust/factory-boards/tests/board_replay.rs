//! Replays `tests/fixtures/board_original.json`, captured from the installed `dist/boards` under
//! Node 20 (see `rust/MAP.md`, factory-boards): each declaration's compiled board and flow, and each
//! refusal message, compared to the original's output.

use std::error::Error;

use factory_boards::decl::BoardDecl;
use factory_boards::{Board, BoardFlow, Phase, board_flow};
use serde_json::{Value, json};

mod common;

use common::*;

type TestResult = Result<(), Box<dyn Error>>;

fn fixture() -> Result<Value, Box<dyn Error>> {
    let text = include_str!("fixtures/board_original.json");
    Ok(serde_json::from_str(text)?)
}

/// `{ phase: title }`-free JSON of a flow, with the same keys the original omits.
fn flow_json(flow: &BoardFlow) -> Value {
    let mut out = serde_json::Map::new();
    out.insert("initialPhase".into(), json!(flow.initial_phase));
    if let Some(completed) = &flow.completed {
        out.insert(
            "completed".into(),
            json!({ "phase": completed.phase, "title": completed.title }),
        );
    }
    if let Some(canceled) = &flow.canceled {
        out.insert(
            "canceled".into(),
            json!({ "phase": canceled.phase, "title": canceled.title }),
        );
    }
    for (key, value) in [
        ("triage", &flow.triage),
        ("pullRequestReview", &flow.pull_request_review),
        ("selfReview", &flow.self_review),
        ("build", &flow.build),
        ("buildRole", &flow.build_role),
    ] {
        if let Some(value) = value {
            out.insert(key.into(), json!(value));
        }
    }
    Value::Object(out)
}

fn phase_json(board: &Board, key: &str) -> Result<Value, Box<dyn Error>> {
    let phase = board.phase(key).ok_or("phase missing")?;
    Ok(json!({
        "kind": phase.kind.as_str(),
        "name": phase.name,
        "nextPhases": phase.next_phases,
        "role": phase.role(),
        "autoStart": phase.auto_start,
        "tools": phase.tools,
    }))
}

fn compare_board(label: &str, expected: &Value, board: &Board) -> TestResult {
    compare_identity(label, expected, board)?;
    compare_transitions_and_roles(label, expected, board)?;
    compare_starts_and_flow(label, expected, board)
}

fn compare_identity(label: &str, expected: &Value, board: &Board) -> TestResult {
    let expected_phases = expected.get("phases").ok_or("expected phases")?;
    let mut phases = serde_json::Map::new();
    for phase in board.phases() {
        phases.insert(phase.key.clone(), phase_json(board, &phase.key)?);
    }
    assert_eq!(Value::Object(phases), *expected_phases, "{label}: phases");
    assert_eq!(board.id(), str_of(expected, "id")?, "{label}: id");
    assert_eq!(board.name(), str_of(expected, "name")?, "{label}: name");
    assert_eq!(
        board.initial_phase(),
        str_of(expected, "initialPhase")?,
        "{label}: initialPhase"
    );
    let closure = board
        .source_closed()
        .map(|closed| json!({ "completed": closed.completed, "canceled": closed.canceled }))
        .unwrap_or(Value::Null);
    assert_eq!(
        closure,
        expected.get("sourceClosed").cloned().unwrap_or(Value::Null),
        "{label}: sourceClosed"
    );
    Ok(())
}

fn compare_transitions_and_roles(label: &str, expected: &Value, board: &Board) -> TestResult {
    let keys: Vec<String> = board.phases().iter().map(|p| p.key.clone()).collect();
    let mut transitions = Vec::new();
    for from in &keys {
        for to in &keys {
            transitions.push(json!([from, to, board.allows_transition(from, to)]));
        }
    }
    assert_eq!(
        Value::Array(transitions),
        expected.get("transitions").cloned().unwrap_or(Value::Null),
        "{label}: transitions"
    );
    let role_for_phase: serde_json::Map<String, Value> = keys
        .iter()
        .map(|key| (key.clone(), json!(board.role_for_phase(key))))
        .collect();
    assert_eq!(
        Value::Object(role_for_phase),
        expected.get("roleForPhase").cloned().unwrap_or(Value::Null),
        "{label}: roleForPhase"
    );
    let roles: Vec<String> = expected
        .get("phaseForRole")
        .and_then(Value::as_object)
        .map(|map| map.keys().cloned().collect())
        .unwrap_or_default();
    let phase_for_role: serde_json::Map<String, Value> = roles
        .iter()
        .map(|role| (role.clone(), json!(board.phase_for_role(role))))
        .collect();
    assert_eq!(
        Value::Object(phase_for_role),
        expected.get("phaseForRole").cloned().unwrap_or(Value::Null),
        "{label}: phaseForRole"
    );
    Ok(())
}

fn compare_starts_and_flow(label: &str, expected: &Value, board: &Board) -> TestResult {
    let keys: Vec<String> = board.phases().iter().map(|p| p.key.clone()).collect();
    let starts: serde_json::Map<String, Value> = keys
        .iter()
        .map(|key| (key.clone(), json!(board.starts_automatically(key))))
        .collect();
    assert_eq!(
        Value::Object(starts),
        expected
            .get("startsAutomatically")
            .cloned()
            .unwrap_or(Value::Null),
        "{label}: startsAutomatically"
    );
    assert_eq!(
        flow_json(&board_flow(board)),
        expected.get("flow").cloned().unwrap_or(Value::Null),
        "{label}: flow"
    );
    Ok(())
}

#[test]
fn captured_boards_compile_and_resolve_to_the_original_output() -> TestResult {
    let fixture = fixture()?;
    let boards = fixture
        .get("boards")
        .and_then(Value::as_array)
        .ok_or("missing boards")?;
    for entry in boards {
        let label = str_of(entry, "label")?;
        let decl = decl_from_json(entry.get("decl").ok_or("missing decl")?)?;
        let board = Board::define(&decl)?;
        let expected = entry.get("expected").ok_or("missing expected")?;
        compare_board(label, expected, &board)?;
    }
    Ok(())
}

#[test]
fn captured_refusals_match_the_original_message() -> TestResult {
    let fixture = fixture()?;
    let errors = fixture
        .get("errors")
        .and_then(Value::as_array)
        .ok_or("missing errors")?;
    for entry in errors {
        let label = str_of(entry, "label")?;
        let decl = decl_from_json(entry.get("decl").ok_or("missing decl")?)?;
        let expected = entry.get("error").ok_or("missing error")?;
        let refusal = match Board::define(&decl) {
            Ok(_) => {
                return Err(format!("{label}: accepted a declaration the original refuses").into());
            }
            Err(error) => error,
        };
        assert_eq!(
            refusal.message(),
            str_of(expected, "message")?,
            "{label}: refusal message"
        );
    }
    Ok(())
}

/// Whether a declaration uses a rule group (`autoStartWhen`, `exitTool.autoApproveWhen`), which the
/// port refuses as not ported.
fn uses_rule_group(decl: &BoardDecl) -> bool {
    decl.phases.iter().any(|(_, phase)| {
        phase.auto_start_when
            || phase
                .exit_tool
                .as_ref()
                .is_some_and(|tool| tool.auto_approve_when)
    })
}

fn pick(value: &Value, keys: &[&str]) -> Value {
    Value::Object(
        keys.iter()
            .map(|key| {
                (
                    (*key).to_owned(),
                    value.get(*key).cloned().unwrap_or(Value::Null),
                )
            })
            .collect(),
    )
}

fn phase_summary(phase: &Phase) -> Value {
    let mut out = pick(
        &json!({
            "kind": phase.kind.as_str(),
            "name": phase.name,
            "nextPhases": phase.next_phases,
            "role": phase.role(),
            "autoStart": phase.auto_start,
        }),
        &["kind", "name", "nextPhases", "role", "autoStart"],
    );
    if let (Some(tool), Some(map)) = (&phase.exit_tool, out.as_object_mut()) {
        map.insert(
            "exitTool".to_owned(),
            json!({ "id": tool.id, "autoApprove": tool.auto_approve }),
        );
    }
    out
}

/// The original's output for a gap case, compared on the fields the port models.
fn compare_gap_success(
    label: &str,
    expected: &Value,
    board: &Board,
    warnings: &Value,
) -> TestResult {
    let expected_phases = expected
        .get("phases")
        .and_then(Value::as_object)
        .ok_or("expected phases")?;
    for phase in board.phases() {
        let want = expected_phases
            .get(&phase.key)
            .ok_or_else(|| format!("{label}: unexpected phase {}", phase.key))?;
        let mut got = phase_summary(phase);
        let mut expect = pick(
            want,
            &[
                "kind",
                "name",
                "nextPhases",
                "role",
                "autoStart",
                "exitTool",
            ],
        );
        if let Some(exit) = want.get("exitTool").filter(|exit| !exit.is_null()) {
            expect["exitTool"] = pick(exit, &["id", "autoApprove"]);
        }
        for field in ["role", "autoStart", "exitTool"] {
            if expect[field].is_null() {
                expect.as_object_mut().map(|map| map.remove(field));
                got.as_object_mut().map(|map| map.remove(field));
            }
        }
        assert_eq!(got, expect, "{label}: phase {}", phase.key);
    }
    assert_eq!(
        flow_json(&board_flow(board)),
        expected.get("flow").cloned().unwrap_or(Value::Null),
        "{label}: flow"
    );
    assert_eq!(
        Value::Array(board.notices().iter().map(|n| json!(n)).collect()),
        *warnings,
        "{label}: warnings"
    );
    Ok(())
}

#[test]
fn gap_cases_match_the_original_or_refuse_the_unported_rule_groups() -> TestResult {
    let text = include_str!("fixtures/board_gaps.json");
    let fixture: Value = serde_json::from_str(text)?;
    let cases = fixture
        .get("cases")
        .and_then(Value::as_array)
        .ok_or("missing cases")?;
    for case in cases {
        let label = str_of(case, "label")?;
        let decl = decl_from_json(case.get("input").ok_or("missing input")?)?;
        let expected = case.get("result").ok_or("missing result")?;
        let rule_group = uses_rule_group(&decl);
        let outcome = Board::define(&decl);
        if expected.get("ok") == Some(&Value::Bool(true)) {
            if rule_group {
                let refusal = match outcome {
                    Ok(_) => return Err(format!("{label}: accepted a rule group").into()),
                    Err(error) => error,
                };
                if !refusal.message().contains("is not ported") {
                    return Err(format!("{label}: {}", refusal.message()).into());
                }
                continue;
            }
            let board = outcome?;
            let warnings = case.get("warnings").ok_or("missing warnings")?;
            compare_gap_success(label, expected, &board, warnings)?;
            continue;
        }
        let refusal = match outcome {
            Ok(_) => {
                return Err(format!("{label}: accepted a declaration the original refuses").into());
            }
            Err(error) => error,
        };
        let message = str_of(expected, "message")?;
        if rule_group && message.contains("is not a valid condition") {
            if !refusal.message().contains("is not ported") {
                return Err(format!("{label}: {}", refusal.message()).into());
            }
        } else {
            assert_eq!(refusal.message(), message, "{label}: refusal message");
        }
    }
    Ok(())
}

/// Replays `tests/fixtures/landing.jsonl`, captured from the shipped `landingPhase` and
/// `resumeLandingPhase` over every captured board (`rust/parity/dispatcher-oracle/landing.mjs`).
#[test]
fn landing_phases_match_the_shipped_helpers() -> TestResult {
    let fixture = fixture()?;
    let mut boards = std::collections::HashMap::new();
    for entry in fixture
        .get("boards")
        .and_then(Value::as_array)
        .ok_or("missing boards")?
    {
        let label = str_of(entry, "label")?.to_owned();
        let decl = decl_from_json(entry.get("decl").ok_or("missing decl")?)?;
        boards.insert(label, Board::define(&decl)?);
    }
    let text = include_str!("fixtures/landing.jsonl");
    let mut graded = 0usize;
    for line in text.lines() {
        let record: Value = serde_json::from_str(line)?;
        let label = str_of(&record, "label")?;
        let board = boards
            .get(label)
            .ok_or_else(|| format!("no board {label}"))?;
        let phase = optional_string(&record, "phase");
        let source_kind = optional_string(&record, "sourceKind");
        let carries = record
            .get("carries")
            .and_then(Value::as_bool)
            .ok_or("carries")?;
        let landing = factory_boards::landing_phase(board, phase.as_deref());
        assert_eq!(landing, str_of(&record, "landing")?, "{record}");
        let resume = factory_boards::resume_landing_phase(
            board,
            phase.as_deref(),
            source_kind.as_deref(),
            carries,
        );
        assert_eq!(resume, str_of(&record, "resume")?, "{record}");
        graded += 1;
    }
    assert!(graded > 0, "no landing cases graded");
    Ok(())
}
