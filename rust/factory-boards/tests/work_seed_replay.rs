//! Replays `workSeedWithTriage` against `tests/fixtures/work_seed_with_triage_original.json`,
//! captured by calling the installed `boards/work-seeds.js` under Node.

use factory_boards::decl::Flag;
use factory_boards::stored_board::{StoredBoard, StoredPhase};
use factory_boards::work_seed_with_triage;
use serde_json::{Value, json};
use std::error::Error;

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/work_seed_with_triage_original.json");

fn optional(text: &Option<String>) -> Value {
    text.as_ref().map_or(Value::Null, |text| json!(text))
}

fn auto_approve(flag: Option<&Flag>) -> Value {
    match flag {
        Some(Flag::Bool(on)) => json!(on),
        Some(Flag::Other) | None => Value::Null,
    }
}

fn runner_json(phase: &StoredPhase) -> Value {
    let Some(runner) = &phase.runner else {
        return Value::Null;
    };
    let goal = runner.goal.as_ref().map(|goal| {
        json!({ "objective": optional(&goal.objective), "maxRuns": goal.max_runs.map(|runs| runs as i64) })
    });
    json!({
        "skill": optional(&runner.skill),
        "context": optional(&runner.context),
        "goal": goal,
    })
}

fn phase_json(phase: &StoredPhase) -> Value {
    let exit_tool = phase.exit_tool.as_ref().map(
        |tool| json!({ "id": tool.id, "autoApprove": auto_approve(tool.auto_approve.as_ref()) }),
    );
    let outcomes: Vec<Value> = phase
        .outcomes
        .iter()
        .map(|outcome| json!({ "key": outcome.key, "label": optional(&outcome.label), "to": outcome.to }))
        .collect();
    json!({
        "key": phase.key,
        "name": phase.name,
        "kind": phase.kind,
        "nextPhases": phase.next_phases,
        "runner": runner_json(phase),
        "exitTool": exit_tool,
        "tools": (!phase.tools.is_empty()).then(|| phase.tools.clone()),
        "outcomes": (!outcomes.is_empty()).then_some(outcomes),
    })
}

fn project(board: &StoredBoard) -> Value {
    json!({
        "key": board.key,
        "name": board.name,
        "description": optional(&board.description),
        "phases": board.phases.iter().map(phase_json).collect::<Vec<_>>(),
    })
}

/// Drops `null` and absent keys so the Rust projection compares with the JS JSON, which omits them.
fn normalise(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .filter(|(_, entry)| !entry.is_null())
                .map(|(key, entry)| (key.clone(), normalise(entry)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(normalise).collect()),
        other => other.clone(),
    }
}

#[test]
fn work_seed_with_triage_matches_js_capture() -> TestResult {
    let expected: Value = serde_json::from_str(FIXTURE)?;
    let actual = normalise(&project(&work_seed_with_triage()));
    if actual != expected {
        let pairs = actual["phases"]
            .as_array()
            .zip(expected["phases"].as_array());
        let first = pairs.and_then(|(a, e)| a.iter().zip(e).find(|(a, e)| a != e));
        return Err(format!("seed mismatch at {first:?}").into());
    }
    Ok(())
}
