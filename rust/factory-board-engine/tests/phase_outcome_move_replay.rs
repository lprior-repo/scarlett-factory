//! Replays `rules/phase-outcome-move.js` `applyPhaseOutcome` captured from the original (node 20)
//! against the Rust port. Stores, the board engine and discovery are recorders that answer from
//! each row's scripted sequence; every returned value, thrown error and call must match exactly.

use std::cell::{Cell, RefCell};
use std::error::Error;

use factory_board_engine::board::{Board, Boards};
use factory_board_engine::phase_outcome_move::{
    Binding, BoardEngine, BoardSource, ClearPhaseOutcome, MoveRequest, MoveResult, OutcomeDeps,
    OutcomeError, OutcomeStore, PullRequestDiscovery, REJECTED_ERROR_NAME, ReviewLinks,
    apply_phase_outcome,
};
use factory_board_engine::store::DependencyError;
use serde_json::{Map, Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/phase_outcome_move.json");

/// One row's scripted answers, consumed in order: cards by `get` (the last repeats), moves by
/// `requestMove`. The captured review linkage is empty, so no linked card reviews the card.
struct Script {
    items: Vec<Value>,
    moves: Vec<Value>,
    gets: Cell<usize>,
    move_calls: Cell<usize>,
    calls: RefCell<Vec<Value>>,
}

impl OutcomeStore for Script {
    fn get_card(&self, org_id: &str, id: &str) -> Result<Option<Value>, DependencyError> {
        self.calls
            .borrow_mut()
            .push(json!({"op": "get", "args": {"orgId": org_id, "id": id}}));
        let index = self.gets.get().min(self.items.len().saturating_sub(1));
        self.gets.set(self.gets.get() + 1);
        Ok(self
            .items
            .get(index)
            .filter(|item| !item.is_null())
            .cloned())
    }

    fn list_linked(&self, card: &Value, limit: usize) -> Result<Vec<Value>, DependencyError> {
        let id = card.get("id").cloned().unwrap_or(Value::Null);
        self.calls
            .borrow_mut()
            .push(json!({"op": "listLinked", "limit": limit, "id": id}));
        Ok(Vec::new())
    }

    fn clear_phase_outcome(&self, _: &ClearPhaseOutcome<'_>) -> Result<(), DependencyError> {
        Err(DependencyError::Failed("no clear in captured rows".into()))
    }
}

impl BoardEngine for Script {
    fn request_move(&self, request: &MoveRequest<'_>) -> Result<MoveResult, DependencyError> {
        let req = serde_json::to_value(request)
            .map_err(|error| DependencyError::Failed(error.to_string()))?;
        self.calls
            .borrow_mut()
            .push(json!({"op": "requestMove", "req": req}));
        let index = self.move_calls.get();
        self.move_calls.set(index + 1);
        let answer = self
            .moves
            .get(index)
            .ok_or_else(|| DependencyError::Failed("no scripted move".into()))?;
        Ok(match answer.get("status").and_then(Value::as_str) {
            Some("accepted") => MoveResult::Accepted,
            _ => MoveResult::Rejected {
                code: answer
                    .get("code")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                reason: answer
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            },
        })
    }
}

impl PullRequestDiscovery for Script {
    fn discover(&self, org_id: &str, factory_project_id: &str) -> Result<(), DependencyError> {
        self.calls.borrow_mut().push(json!({
            "op": "discover",
            "args": {"orgId": org_id, "factoryProjectId": factory_project_id},
        }));
        Ok(())
    }
}

struct FixedBoards(Boards);

impl BoardSource for FixedBoards {
    fn load(&self, _: &Binding<'_>) -> Result<Boards, DependencyError> {
        Ok(self.0.clone())
    }
}

/// The captured rows have no linked pull request cards, so no linkage is found.
struct NoLinks;

impl ReviewLinks for NoLinks {
    fn has_pull_request(&self, _: &Value) -> bool {
        false
    }

    fn reviewed_on_linked_card(&self, _: &Value, linked: &[Value]) -> bool {
        !linked.is_empty()
    }
}

fn text<'v>(value: &'v Value, key: &str) -> Result<&'v str, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing text field {key}").into())
}

fn boards_of(phases: &Value) -> Result<Boards, Box<dyn Error>> {
    let phases: Map<String, Value> = phases
        .as_object()
        .ok_or("phases must be an object")?
        .clone();
    let mut boards = Boards::new();
    boards.insert("work".into(), Board::new(phases));
    Ok(boards)
}

fn output_of(result: Result<bool, OutcomeError>) -> Result<Value, Box<dyn Error>> {
    Ok(match result {
        Ok(returned) => json!({"returned": returned}),
        Err(OutcomeError::Rejected {
            code,
            message,
            settled,
        }) => json!({"threw": {
            "name": REJECTED_ERROR_NAME,
            "code": code,
            "settled": settled,
            "message": message,
        }}),
        Err(other) => return Err(format!("unexpected failure: {other:?}").into()),
    })
}

/// Replays one row's input through `apply_phase_outcome`, returning the output and the calls.
fn replay_row(
    boards: &FixedBoards,
    binding: &Binding<'_>,
    input: &Value,
) -> Result<(Value, Vec<Value>), Box<dyn Error>> {
    let script = Script {
        items: input
            .get("items")
            .and_then(Value::as_array)
            .ok_or("row lacks items")?
            .clone(),
        moves: input
            .get("moves")
            .and_then(Value::as_array)
            .ok_or("row lacks moves")?
            .clone(),
        gets: Cell::new(0),
        move_calls: Cell::new(0),
        calls: RefCell::new(Vec::new()),
    };
    let discover = input
        .get("discover")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let deps = OutcomeDeps {
        store: &script,
        boards,
        engine: &script,
        links: &NoLinks,
        discover: discover.then_some(&script as &dyn PullRequestDiscovery),
    };
    let output = output_of(apply_phase_outcome(&deps, binding))?;
    Ok((output, script.calls.into_inner()))
}

#[test]
fn phase_outcome_move_matches_original_outcomes_and_calls() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let boards = FixedBoards(boards_of(
        fixture.get("phases").ok_or("fixture lacks phases")?,
    )?);
    let binding_json = fixture.get("binding").ok_or("fixture lacks binding")?;
    let binding = Binding {
        id: text(binding_json, "id")?,
        org_id: text(binding_json, "orgId")?,
        factory_project_id: text(binding_json, "factoryProjectId")?,
        work_item_id: text(binding_json, "workItemId")?,
        role: text(binding_json, "role")?,
    };
    let rows = fixture
        .get("rows")
        .and_then(Value::as_array)
        .ok_or("fixture lacks rows")?;
    if rows.is_empty() {
        return Err("fixture has no rows".into());
    }
    let mut failures = Vec::new();
    for row in rows {
        let name = text(row, "name")?;
        let input = row.get("input").ok_or("row lacks input")?;
        let (output, calls) = replay_row(&boards, &binding, input)?;
        let expect_output = row.get("output").ok_or("row lacks output")?;
        let expect_calls = row.get("calls").ok_or("row lacks calls")?;
        if &output != expect_output || &Value::Array(calls.clone()) != expect_calls {
            failures.push(format!(
                "{name}: got {output} {calls:?}, expected {expect_output} {expect_calls}"
            ));
        }
    }
    if !failures.is_empty() {
        return Err(format!("failures: {failures:#?}").into());
    }
    Ok(())
}
