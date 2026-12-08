//! Replays `rules/phase-outcome-move.js` `applyPhaseOutcome` captured from the original (node 20)
//! against the Rust port. Stores, the board engine and discovery are recorders that answer from
//! each row's scripted sequence; every returned value, thrown error and call must match exactly.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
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
const LINKED_FIXTURE: &str = include_str!("fixtures/phase_outcome_move_linked.json");

/// One row's scripted answers, consumed in order: cards by `get`, linked lists by `listLinked`,
/// moves by `requestMove` and clear outcomes by the metadata update (each sequence's last answer
/// repeats). `clears` holds `true` for a revision conflict.
struct Script {
    items: Vec<Value>,
    moves: Vec<Value>,
    linked: RefCell<VecDeque<Vec<Value>>>,
    clears: RefCell<VecDeque<bool>>,
    gets: Cell<usize>,
    move_calls: Cell<usize>,
    calls: RefCell<Vec<Value>>,
}

/// Pops the next scripted answer; the last one repeats once it is the only one left.
fn next_answer<T: Clone>(queue: &RefCell<VecDeque<T>>) -> Option<T> {
    let mut queue = queue.borrow_mut();
    if queue.len() > 1 {
        queue.pop_front()
    } else {
        queue.front().cloned()
    }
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
        Ok(next_answer(&self.linked).unwrap_or_default())
    }

    fn clear_phase_outcome(&self, args: &ClearPhaseOutcome<'_>) -> Result<(), DependencyError> {
        self.calls
            .borrow_mut()
            .push(json!({"op": "update", "args": {
                "expectedRevision": args.expected_revision,
                "patch": {"metadata": {"phaseOutcome": null}},
                "userId": args.user_id,
            }}));
        match next_answer(&self.clears) {
            Some(true) => Err(DependencyError::Conflict),
            _ => Ok(()),
        }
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

/// `reviewedOnLinkedCard` for rows without canceled cards: a linked pull-request card whose
/// parent is the card. `hasPullRequest` is false for every captured card.
struct PrLinks;

impl ReviewLinks for PrLinks {
    fn has_pull_request(&self, _: &Value) -> bool {
        false
    }

    fn reviewed_on_linked_card(&self, card: &Value, linked: &[Value]) -> bool {
        linked.iter().any(|link| {
            link.get("parentWorkItemId") == card.get("id")
                && link
                    .pointer("/externalSource/integrationId")
                    .and_then(Value::as_str)
                    .is_some_and(|id| id == "github" || id == "gitlab")
                && link.pointer("/externalSource/type").and_then(Value::as_str)
                    == Some("pull-request")
        })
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
        linked: RefCell::new(
            input
                .get("linkedSeq")
                .and_then(Value::as_array)
                .map(|seq| seq.iter().filter_map(|l| l.as_array().cloned()).collect())
                .unwrap_or_else(|| VecDeque::from([Vec::new()])),
        ),
        clears: RefCell::new(
            input
                .get("clears")
                .and_then(Value::as_array)
                .map(|c| c.iter().map(|v| v.as_str() == Some("conflict")).collect())
                .unwrap_or_default(),
        ),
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
        links: &PrLinks,
        discover: discover.then_some(&script as &dyn PullRequestDiscovery),
    };
    let output = output_of(apply_phase_outcome(&deps, binding))?;
    Ok((output, script.calls.into_inner()))
}

#[test]
fn phase_outcome_move_matches_original_outcomes_and_calls() -> TestResult {
    replay(FIXTURE)
}

#[test]
fn phase_outcome_move_linked_pull_request_rows_match_original() -> TestResult {
    replay(LINKED_FIXTURE)
}

fn replay(fixture_text: &str) -> TestResult {
    let fixture: Value = serde_json::from_str(fixture_text)?;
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
