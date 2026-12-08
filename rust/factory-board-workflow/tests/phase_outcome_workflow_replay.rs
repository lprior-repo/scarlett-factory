//! Replays accepted and refused run-ended phase outcomes captured from the installed JS engine.

use std::cell::RefCell;
use std::collections::BTreeMap;

use factory_board_engine::board::{Board as OutcomeBoard, Boards as OutcomeBoards};
use factory_board_engine::phase_outcome_move::{
    Binding, BoardSource as OutcomeBoardSource, ClearPhaseOutcome, OutcomeStore, ReviewLinks,
};
use factory_board_engine::store::DependencyError;
use factory_board_workflow::{
    AutoStart, Board, Boards, Engine, MoveRequest, PhaseOutcomeAdapter, RunEnd, RunStore,
    Transitions, WorkItems,
};
use mastra_contracts::factory_board_run::Actor;
use serde_json::{Map, Value, json};

const FIXTURE: &str = include_str!("fixtures/phase_outcome_workflow.json");

struct State {
    card: RefCell<Value>,
    run: RefCell<Value>,
}

impl WorkItems for State {
    fn get(&self, _org_id: &str, id: &str) -> Result<Option<Value>, String> {
        let card = self.card.borrow();
        Ok((card.get("id").and_then(Value::as_str) == Some(id)).then(|| (*card).clone()))
    }
}

impl OutcomeStore for State {
    fn get_card(&self, _org_id: &str, id: &str) -> Result<Option<Value>, DependencyError> {
        let card = self.card.borrow();
        Ok((card.get("id").and_then(Value::as_str) == Some(id)).then(|| (*card).clone()))
    }

    fn list_linked(&self, _card: &Value, _limit: usize) -> Result<Vec<Value>, DependencyError> {
        Err(DependencyError::Failed(
            "unexpected linked-card lookup in non-review outcome".to_owned(),
        ))
    }

    fn clear_phase_outcome(&self, _args: &ClearPhaseOutcome<'_>) -> Result<(), DependencyError> {
        Err(DependencyError::Failed(
            "unexpected phase-outcome clear in non-review outcome".to_owned(),
        ))
    }
}

impl RunStore for State {
    fn get(&self, _run_id: &str) -> Result<Option<Value>, String> {
        let run = self.run.borrow();
        Ok((!run.is_null()).then(|| (*run).clone()))
    }

    fn put(&self, _run_id: &str, payload: Value) -> Result<(), String> {
        *self.run.borrow_mut() = payload;
        Ok(())
    }

    fn delete(&self, _run_id: &str) -> Result<(), String> {
        *self.run.borrow_mut() = Value::Null;
        Ok(())
    }
}

struct BoardSet(Map<String, Value>);

impl Boards for BoardSet {
    fn board(
        &self,
        _org_id: &str,
        _project_id: &str,
        board_id: &str,
    ) -> Result<Option<Board>, String> {
        Ok((board_id == "work").then(|| Board::new(board_id, self.0.clone())))
    }
}

impl OutcomeBoardSource for BoardSet {
    fn load(&self, _binding: &Binding<'_>) -> Result<OutcomeBoards, DependencyError> {
        Ok(BTreeMap::from([(
            "work".to_owned(),
            OutcomeBoard::new(self.0.clone()),
        )]))
    }
}

struct NoAutoStart;

impl AutoStart for NoAutoStart {
    fn starts_in_auto_phase(
        &self,
        _board: &Board,
        _item: &Value,
        _run: &Value,
    ) -> Result<bool, String> {
        Ok(false)
    }
}

struct NoReviewLinks;

impl ReviewLinks for NoReviewLinks {
    fn has_pull_request(&self, _card: &Value) -> bool {
        false
    }

    fn reviewed_on_linked_card(
        &self,
        _boards: &OutcomeBoards,
        _card: &Value,
        _linked: &[Value],
    ) -> bool {
        false
    }
}

struct TransitionRecorder<'a> {
    state: &'a State,
    answer: Value,
    requests: RefCell<Vec<Value>>,
    run_before: RefCell<Option<Value>>,
}

impl Transitions for TransitionRecorder<'_> {
    fn transition(&self, request: &MoveRequest) -> Result<Value, String> {
        *self.run_before.borrow_mut() = Some(self.state.run.borrow().clone());
        self.requests.borrow_mut().push(transition_args(request)?);
        if self.answer.get("status").and_then(Value::as_str) == Some("accepted") {
            let revision = self
                .answer
                .get("revision")
                .and_then(Value::as_u64)
                .ok_or("accepted transition has no revision")?;
            let mut card = self.state.card.borrow_mut();
            let object = card.as_object_mut().ok_or("test card must be an object")?;
            object.insert("stages".to_owned(), json!([request.stage]));
            object.insert("revision".to_owned(), json!(revision));
        }
        Ok(self.answer.clone())
    }
}

fn transition_args(request: &MoveRequest) -> Result<Value, String> {
    let actor_kind = match request.actor {
        Actor::Human => "human",
        Actor::Agent => "agent",
        Actor::Other => "other",
    };
    let binding_id = request
        .actor_binding_id
        .as_deref()
        .ok_or("outcome request has no actor binding id")?;
    let role = request
        .actor_role
        .as_deref()
        .ok_or("outcome request has no actor role")?;
    let ingress = request
        .ingress
        .as_ref()
        .ok_or("outcome request has no ingress")?;
    let cause = request
        .cause
        .as_deref()
        .ok_or("outcome request has no cause")?;
    Ok(json!({
        "orgId": request.org_id,
        "factoryProjectId": request.factory_project_id,
        "workItemId": request.work_item_id,
        "board": request.board,
        "stage": request.stage,
        "expectedRevision": request.expected_revision,
        "actor": {"type": actor_kind, "bindingId": binding_id, "role": role},
        "ingress": {"type": ingress.kind, "identity": ingress.identity},
        "cause": cause,
    }))
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing text field {key}"))
}

fn run_end_of(row: &Value) -> Result<RunEnd, String> {
    let binding = row.get("binding").ok_or("row lacks binding")?;
    Ok(RunEnd {
        org_id: text(binding, "orgId")?.to_owned(),
        factory_project_id: text(binding, "factoryProjectId")?.to_owned(),
        work_item_id: text(binding, "workItemId")?.to_owned(),
        binding_id: Some(text(binding, "id")?.to_owned()),
        role: text(binding, "role")?.to_owned(),
        run_end: binding
            .get("runEnd")
            .and_then(Value::as_str)
            .map(str::to_owned),
        runs_again: binding.get("runsAgain").and_then(Value::as_bool),
    })
}

fn replay_row(row: &Value, phases: &Map<String, Value>) -> Result<(), String> {
    let name = text(row, "name")?;
    let state = State {
        card: RefCell::new(
            row.get("initialCard")
                .cloned()
                .ok_or("row lacks initialCard")?,
        ),
        run: RefCell::new(
            row.get("initialRunPayload")
                .cloned()
                .ok_or("row lacks initialRunPayload")?,
        ),
    };
    let boards = BoardSet(phases.clone());
    let transitions = TransitionRecorder {
        state: &state,
        answer: row
            .get("transitionResult")
            .cloned()
            .ok_or("row lacks transitionResult")?,
        requests: RefCell::new(Vec::new()),
        run_before: RefCell::new(None),
    };
    let links = NoReviewLinks;
    let auto_start = NoAutoStart;
    let outcomes = PhaseOutcomeAdapter::new(&state, &boards, &links, None);
    let engine = Engine {
        work_items: &state,
        boards: &boards,
        transitions: &transitions,
        store: &state,
        auto_start: &auto_start,
        outcomes: &outcomes,
    };
    let result = engine.run_ended(&run_end_of(row)?);
    check_result(row, result)?;
    check_transition(row, &transitions, name)?;
    check_state(row, &state, &engine, name)
}

fn check_result(row: &Value, result: Result<bool, String>) -> Result<(), String> {
    let expected = row.get("result").ok_or("row lacks result")?;
    if let Some(returned) = expected.get("returned").and_then(Value::as_bool) {
        return match result {
            Ok(actual) if actual == returned => Ok(()),
            other => Err(format!("returned {other:?}, expected {returned}")),
        };
    }
    let message = expected
        .pointer("/threw/message")
        .and_then(Value::as_str)
        .ok_or("refusal lacks captured message")?;
    match result {
        Err(actual) if actual == message => Ok(()),
        other => Err(format!("refusal {other:?} != {message}")),
    }
}

fn check_transition(
    row: &Value,
    transitions: &TransitionRecorder<'_>,
    name: &str,
) -> Result<(), String> {
    let expected = row.get("transition").ok_or("row lacks transition")?;
    let requests = transitions.requests.borrow();
    if requests.len() != 1 || requests.first() != Some(expected) {
        return Err(format!(
            "{name}: transition args {:?} != {expected}",
            *requests
        ));
    }
    let run_before = transitions
        .run_before
        .borrow()
        .clone()
        .ok_or_else(|| format!("{name}: no transition was sent"))?;
    let expected_before = row
        .get("runBeforeTransition")
        .ok_or("row lacks runBeforeTransition")?;
    if &run_before != expected_before {
        return Err(format!("{name}: run was not reduced before transition"));
    }
    Ok(())
}

fn check_state(row: &Value, state: &State, engine: &Engine<'_>, name: &str) -> Result<(), String> {
    let expected_card = row.get("card").ok_or("row lacks card")?;
    let card = state.card.borrow();
    if &*card != expected_card {
        return Err(format!("{name}: card state differs from JS capture"));
    }
    let expected_run = row.get("runPayload").ok_or("row lacks runPayload")?;
    if &*state.run.borrow() != expected_run {
        return Err(format!("{name}: run payload differs from JS capture"));
    }
    let description = engine
        .describe(text(
            row.get("binding").ok_or("row lacks binding")?,
            "workItemId",
        )?)?
        .ok_or("run description is missing")?;
    if &description != row.get("describe").ok_or("row lacks describe")? {
        return Err(format!("{name}: description differs from JS capture"));
    }
    Ok(())
}

#[test]
fn run_end_applies_outcome_after_reduction_and_matches_js_transition() -> Result<(), String> {
    let fixture: Value = serde_json::from_str(FIXTURE).map_err(|error| error.to_string())?;
    let phases = fixture
        .get("phases")
        .and_then(Value::as_object)
        .cloned()
        .ok_or("fixture lacks phases")?;
    let rows = fixture
        .get("rows")
        .and_then(Value::as_array)
        .ok_or("fixture lacks rows")?;
    if rows.is_empty() {
        return Err("fixture contains no outcome scenarios".to_owned());
    }
    rows.iter().try_for_each(|row| replay_row(row, &phases))
}
