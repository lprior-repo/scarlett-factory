//! Replays `tests/fixtures/board_original.json`, captured from the installed `dist/boards` under
//! Node 20 (see `rust/MAP.md`, factory-boards): each declaration's compiled board and flow, and each
//! refusal message, compared to the original's output.

use std::error::Error;

use factory_boards::board::{BoardDecl, OutcomeDecl, PhaseDecl, RunnerDecl, SourceClosedDecl};
use factory_boards::{Board, BoardFlow, board_flow};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

fn fixture() -> Result<Value, Box<dyn Error>> {
    let text = include_str!("fixtures/board_original.json");
    Ok(serde_json::from_str(text)?)
}

fn str_of<'a>(value: &'a Value, key: &str) -> Result<&'a str, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing string `{key}`").into())
}

fn list_of(value: &Value, key: &str) -> Result<Vec<String>, Box<dyn Error>> {
    let items = value
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("missing list `{key}`"))?;
    items
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("non-string in `{key}`").into())
        })
        .collect()
}

fn optional_string(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// Reads one declaration as the original's `buildBoard` input.
fn decl_from_json(value: &Value) -> Result<BoardDecl, Box<dyn Error>> {
    let phases = value
        .get("phases")
        .and_then(Value::as_object)
        .ok_or("missing phases")?
        .iter()
        .map(|(key, phase)| Ok((key.clone(), phase_from_json(phase)?)))
        .collect::<Result<Vec<_>, Box<dyn Error>>>()?;
    let source_closed = match value.get("sourceClosed") {
        None | Some(Value::Null) => None,
        Some(closed) => Some(SourceClosedDecl {
            completed: str_of(closed, "completed")?.to_owned(),
            canceled: str_of(closed, "canceled")?.to_owned(),
        }),
    };
    Ok(BoardDecl {
        id: str_of(value, "id")?.to_owned(),
        name: optional_string(value, "name"),
        initial_phase: str_of(value, "initialPhase")?.to_owned(),
        source_closed,
        phases,
    })
}

fn phase_from_json(value: &Value) -> Result<PhaseDecl, Box<dyn Error>> {
    let outcomes = match value.get("outcomes") {
        None => None,
        Some(list) => Some(
            list.as_array()
                .ok_or("outcomes must be a list")?
                .iter()
                .map(|outcome| {
                    Ok(OutcomeDecl {
                        key: str_of(outcome, "key")?.to_owned(),
                        label: optional_string(outcome, "label"),
                        to: str_of(outcome, "to")?.to_owned(),
                    })
                })
                .collect::<Result<Vec<_>, Box<dyn Error>>>()?,
        ),
    };
    Ok(PhaseDecl {
        name: optional_string(value, "name"),
        kind: str_of(value, "kind")?.to_owned(),
        next: optional_string(value, "next"),
        next_phases: if value.get("nextPhases").is_some() {
            list_of(value, "nextPhases")?
        } else {
            Vec::new()
        },
        role: optional_string(value, "role"),
        runner: value.get("runner").map(|runner| RunnerDecl {
            context: optional_string(runner, "context"),
        }),
        auto_start: value.get("autoStart").and_then(Value::as_bool),
        tools: value
            .get("tools")
            .map(|_| list_of(value, "tools"))
            .transpose()?,
        outcomes,
    })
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
