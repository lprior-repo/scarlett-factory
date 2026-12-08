//! Replays `boards/relocate.js` `moveCardToBoard` captured from the original (node 20) against the
//! Rust port. The store is a recorder: each row's writes must match the original's exactly.

use std::cell::RefCell;
use std::error::Error;

use factory_board_engine::board::{Board, Boards};
use factory_board_engine::relocate::{
    BoardUpdate, CardSnapshot, SupersedeDecisions, WorkItemStore, move_card_to_board,
};
use factory_board_engine::store::DependencyError;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/relocate.json");

/// Records the writes a move makes and answers each update with the row's `store` mode.
struct Recorder {
    mode: String,
    calls: RefCell<Vec<Value>>,
}

impl WorkItemStore for Recorder {
    fn update_board(&self, update: &BoardUpdate<'_>) -> Result<bool, DependencyError> {
        self.calls.borrow_mut().push(json!({
            "op": "update",
            "args": {
                "orgId": update.org_id,
                "id": update.id,
                "userId": update.user_id,
                "patch": {"board": update.board, "stages": [update.stage]},
                "expectedRevision": update.expected_revision,
                "expectedBoard": update.expected_board,
            },
        }));
        match self.mode.as_str() {
            "false" => Ok(false),
            "conflict" => Err(DependencyError::Conflict),
            "throw" => Err(DependencyError::Failed("db down".into())),
            _ => Ok(true),
        }
    }

    fn supersede_decisions(&self, args: &SupersedeDecisions<'_>) -> Result<(), DependencyError> {
        self.calls.borrow_mut().push(json!({
            "op": "supersede",
            "args": {
                "orgId": args.org_id,
                "factoryProjectId": args.factory_project_id,
                "workItemId": args.work_item_id,
            },
        }));
        Ok(())
    }
}

fn text<'v>(value: &'v Value, key: &str) -> Result<&'v str, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing text field {key}").into())
}

fn boards_of(spec: &Value) -> Result<Boards, Box<dyn Error>> {
    let object = spec.as_object().ok_or("boards must be an object")?;
    let mut boards = Boards::new();
    for (id, board) in object {
        let phases = board
            .get("phases")
            .and_then(Value::as_object)
            .ok_or("board lacks phases")?;
        let initial = text(board, "initialPhase")?;
        boards.insert(
            id.clone(),
            Board::new(phases.clone()).with_initial_phase(initial),
        );
    }
    Ok(boards)
}

fn replay(boards: &Boards, input: &Value) -> Result<(Value, Vec<Value>), Box<dyn Error>> {
    let item = input.get("item").ok_or("row lacks item")?;
    let stages = item
        .get("stages")
        .and_then(Value::as_array)
        .ok_or("item lacks stages")?
        .iter()
        .map(|stage| {
            stage
                .as_str()
                .map(str::to_owned)
                .ok_or("stage must be text")
        })
        .collect::<Result<Vec<_>, _>>()?;
    let sessions = item
        .get("sessions")
        .and_then(Value::as_object)
        .ok_or("item lacks sessions")?;
    let board = match item.get("board") {
        None | Some(Value::Null) => None,
        Some(value) => Some(value.as_str().ok_or("board must be text")?),
    };
    let revision = item
        .get("revision")
        .and_then(Value::as_u64)
        .ok_or("item lacks revision")?;
    let card = CardSnapshot {
        org_id: text(item, "orgId")?,
        id: text(item, "id")?,
        factory_project_id: text(item, "factoryProjectId")?,
        revision,
        board,
        stages: &stages,
        sessions,
    };
    let target_stage = input.get("targetStage").and_then(Value::as_str);
    let recorder = Recorder {
        mode: text(input, "store")?.to_owned(),
        calls: RefCell::new(Vec::new()),
    };
    let output = match move_card_to_board(
        &recorder,
        boards,
        text(input, "userId")?,
        &card,
        text(input, "targetBoard")?,
        target_stage,
    ) {
        Ok(outcome) => json!({"returned": outcome.as_str()}),
        Err(DependencyError::Failed(message)) => json!({"threw": message}),
        Err(DependencyError::Conflict) => json!({"threw": "conflict"}),
    };
    Ok((output, recorder.calls.into_inner()))
}

#[test]
fn relocate_matches_original_outcomes_and_writes() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let boards = boards_of(fixture.get("boards").ok_or("fixture lacks boards")?)?;
    let rows = fixture
        .get("rows")
        .and_then(Value::as_array)
        .ok_or("fixture lacks rows")?;
    let mut failures = Vec::new();
    for row in rows {
        let name = text(row, "name")?;
        let input = row.get("input").ok_or("row lacks input")?;
        let (output, calls) = replay(&boards, input)?;
        let expect_output = row.get("output").ok_or("row lacks output")?;
        let expect_calls = row.get("calls").ok_or("row lacks calls")?;
        if &output != expect_output || &Value::Array(calls.clone()) != expect_calls {
            failures.push(format!(
                "{name}: got {output} {calls:?}, expected {expect_output} {expect_calls}"
            ));
        }
    }
    if rows.is_empty() {
        return Err("fixture has no rows".into());
    }
    if !failures.is_empty() {
        return Err(format!("failures: {failures:#?}").into());
    }
    Ok(())
}
