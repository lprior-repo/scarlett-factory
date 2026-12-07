//! Replays `tests/fixtures/stored_board_original.json`, captured from the installed
//! `dist/boards/stored-board.js` under Node 20 (see `rust/MAP.md`, factory-boards). Each stored
//! definition's compiled board, each refusal message, and each code-behaviour conflict list is
//! compared to the original's output.

use std::error::Error;

use factory_boards::{
    Board, StoredBoard, StoredPhase, code_behaviour_conflicts, compile_stored_board,
};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

fn fixture() -> Result<Value, Box<dyn Error>> {
    let text = include_str!("fixtures/stored_board_original.json");
    Ok(serde_json::from_str(text)?)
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
            let runner_context = phase
                .get("runner")
                .and_then(|runner| runner.get("context"))
                .and_then(Value::as_str)
                .map(str::to_owned);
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
                runner_context,
                auto_start: phase
                    .get("autoStart")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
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
        let board = compile_stored_board(&stored).map_err(|e| format!("{label}: {e}"))?;
        let actual = project(&board);
        if &actual != expected {
            return Err(format!("{label}: compiled board differs\n{actual}\n{expected}").into());
        }
    }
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
        match compile_stored_board(&stored) {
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
        let code = compile_stored_board(&stored_from_json(code_json)?)?;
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
