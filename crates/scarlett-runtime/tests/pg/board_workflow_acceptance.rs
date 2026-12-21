use std::cell::RefCell;
use std::collections::BTreeMap;
use std::error::Error;
use std::sync::atomic::AtomicU64;

use scarlett_core::board_engine::phase_outcome_move::BoardEngine as OutcomeBoardEngine;
use scarlett_core::board_workflow::{
    AutoStart, Board, Boards, Engine, MoveIngress, MoveRequest, PhaseOutcomes, RunEnd, RunPause,
    Transitions, WorkItems,
};
use scarlett_core::contracts::factory_board_run::Actor;
use scarlett_runtime::pg::{
    factory_board_workflow::{FactoryBoardWorkflow, WorkflowRunStore},
    workflow_schema::initialize_public_workflow_schema,
};
use serde_json::{Map, Value};

#[path = "support/mod.rs"]
mod support;

const FIXTURE: &str = include_str!(
    "../../../scarlett-core/tests/board_workflow/fixtures/board_workflow_acceptance.json"
);
const ORG: &str = "org-1";
const PROJ: &str = "proj-1";
const BOARD: &str = "acceptance-board";
const CARD: &str = "card-1";
const ACTOR_ID: &str = "alice";
const BASE_TIME_MS: u64 = 1_700_000_000_000;

struct Items(RefCell<BTreeMap<String, Value>>);
impl WorkItems for Items {
    fn get(&self, _org: &str, id: &str) -> Result<Option<Value>, String> {
        Ok(self.0.borrow().get(id).cloned())
    }
}

struct Board0(Board);
impl Boards for Board0 {
    fn board(&self, _org: &str, _project: &str, board_id: &str) -> Result<Option<Board>, String> {
        Ok((board_id == self.0.id()).then(|| self.0.clone()))
    }
}

#[derive(Default)]
struct Recorded {
    answers: RefCell<Vec<Result<Value, String>>>,
    requests: RefCell<Vec<MoveRequest>>,
}
impl Transitions for Recorded {
    fn transition(&self, request: &MoveRequest) -> Result<Value, String> {
        self.requests.borrow_mut().push(request.clone());
        self.answers.borrow_mut().remove(0)
    }
}

struct NoOutcomes;
impl PhaseOutcomes for NoOutcomes {
    fn apply(&self, _: &RunEnd, _: &dyn OutcomeBoardEngine) -> Result<bool, String> {
        Err("phase outcome was not expected in the acceptance journal".to_owned())
    }
}

struct NoAutoStart;
impl AutoStart for NoAutoStart {
    fn starts_in_auto_phase(&self, _: &Board, _: &Value, _: &Value) -> Result<bool, String> {
        Err("auto-start was not expected in the acceptance journal".to_owned())
    }
}

fn board_from_facts(facts: &Value) -> Result<Board, String> {
    let id = facts
        .get("id")
        .and_then(Value::as_str)
        .ok_or("boardFacts.id")?;
    let phases: Map<String, Value> = facts
        .get("phases")
        .and_then(Value::as_object)
        .cloned()
        .ok_or("boardFacts.phases")?;
    Ok(Board::new(id, phases))
}

fn text_of(value: &Value, key: &str) -> Result<String, String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("missing {key}"))
}

fn move_request(step: &Value, expected_revision: u64) -> Result<MoveRequest, String> {
    let ingress = step.pointer("/ingress").ok_or("move ingress")?;
    Ok(MoveRequest {
        org_id: ORG.to_owned(),
        factory_project_id: PROJ.to_owned(),
        work_item_id: CARD.to_owned(),
        board: BOARD.to_owned(),
        stage: text_of(step, "stage")?,
        expected_revision,
        actor: Actor::Human,
        actor_id: Some(ACTOR_ID.to_owned()),
        actor_binding_id: None,
        actor_role: None,
        ingress: Some(MoveIngress {
            kind: text_of(ingress, "type")?,
            identity: text_of(ingress, "identity")?,
        }),
        cause: step.get("cause").and_then(Value::as_str).map(str::to_owned),
    })
}

fn run_end_of(step: &Value) -> Result<RunEnd, String> {
    let binding = step.get("binding").ok_or("runEnded binding")?;
    Ok(RunEnd {
        org_id: text_of(binding, "orgId")?,
        factory_project_id: text_of(binding, "factoryProjectId")?,
        work_item_id: text_of(binding, "workItemId")?,
        binding_id: binding
            .get("bindingId")
            .and_then(Value::as_str)
            .map(str::to_owned),
        role: text_of(binding, "role")?,
        run_end: binding
            .get("runEnd")
            .and_then(Value::as_str)
            .map(str::to_owned),
        runs_again: binding.get("runsAgain").and_then(Value::as_bool),
    })
}

fn run_pause_of(step: &Value) -> Result<RunPause, String> {
    let binding = step.get("binding").ok_or("runPaused binding")?;
    Ok(RunPause {
        org_id: text_of(binding, "orgId")?,
        factory_project_id: text_of(binding, "factoryProjectId")?,
        work_item_id: text_of(binding, "workItemId")?,
        role: text_of(binding, "role")?,
    })
}

fn answered_of(step: &Value) -> Result<Result<Value, String>, String> {
    match step.get("error").and_then(Value::as_str) {
        Some(error) => Err(error.to_owned()),
        None => Ok(Ok(step.get("result").cloned().ok_or("move result")?)),
    }
}

fn apply_entry(items: &Items, step: &Value) {
    if let Some(item) = items
        .0
        .borrow_mut()
        .get_mut(CARD)
        .and_then(Value::as_object_mut)
    {
        if let Some(stages) = step.get("stages") {
            item.insert("stages".to_owned(), stages.clone());
        }
        if let Some(revision) = step.get("revision") {
            item.insert("revision".to_owned(), revision.clone());
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires disposable local PostgreSQL"]
async fn board_workflow_acceptance_replays_through_pg_bridge_with_restart()
-> Result<(), Box<dyn Error>> {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let steps = fixture
        .pointer("/journal/steps")
        .and_then(Value::as_array)
        .ok_or("journal.steps")?;
    let seeded = fixture.get("seededItem").ok_or("seededItem")?;
    assert_eq!(steps.len(), 17, "the acceptance journal holds 17 steps");

    let pool = support::pool().await?;
    initialize_public_workflow_schema(&pool).await?;
    let cleanup = FactoryBoardWorkflow::new(&pool);
    let _ = cleanup.delete(CARD, "acceptance-cleanup").await;

    let items = Items(RefCell::new(BTreeMap::from([(
        CARD.to_owned(),
        seeded.clone(),
    )])));
    let boards = Board0(board_from_facts(
        fixture.get("boardFacts").ok_or("boardFacts")?,
    )?);
    let recorded = Recorded::default();
    let no_outcomes = NoOutcomes;
    let no_auto_start = NoAutoStart;
    let workflow = FactoryBoardWorkflow::new(&pool);
    let clock = AtomicU64::new(BASE_TIME_MS);

    let owner_one = "acceptance-drive-1".to_owned();
    let counter_one = AtomicU64::new(0);
    let store_one = WorkflowRunStore::new(&workflow, &owner_one, &clock, &counter_one);
    let owner_two = "acceptance-drive-2".to_owned();
    let counter_two = AtomicU64::new(0);
    let store_two = WorkflowRunStore::new(&workflow, &owner_two, &clock, &counter_two);

    let mut engine = Engine {
        work_items: &items,
        boards: &boards,
        transitions: &recorded,
        store: &store_one,
        auto_start: &no_auto_start,
        outcomes: &no_outcomes,
    };

    let mut expected_revision = seeded.get("revision").and_then(Value::as_u64).unwrap_or(0);
    let expected_first_request = MoveRequest {
        org_id: ORG.to_owned(),
        factory_project_id: PROJ.to_owned(),
        work_item_id: CARD.to_owned(),
        board: BOARD.to_owned(),
        stage: "planning".to_owned(),
        expected_revision: 0,
        actor: Actor::Human,
        actor_id: Some(ACTOR_ID.to_owned()),
        actor_binding_id: None,
        actor_role: None,
        ingress: Some(MoveIngress {
            kind: "human".to_owned(),
            identity: "alice:intake->planning:1".to_owned(),
        }),
        cause: None,
    };

    for step in steps {
        let name = step.get("name").and_then(Value::as_str).unwrap_or("");
        match name {
            "restart" => {
                engine = Engine {
                    work_items: &items,
                    boards: &boards,
                    transitions: &recorded,
                    store: &store_two,
                    auto_start: &no_auto_start,
                    outcomes: &no_outcomes,
                };
            }
            "move" => {
                let answered = answered_of(step)?;
                recorded.answers.borrow_mut().clear();
                recorded.answers.borrow_mut().push(answered.clone());
                apply_entry(&items, step);
                let request = move_request(step, expected_revision)?;
                let got = engine.request_move(&request);
                match (&got, &answered) {
                    (Ok(got), Ok(want)) if got == want => {}
                    (Err(got), Err(want)) if got == want => {}
                    _ => {
                        let identity = step
                            .pointer("/ingress/identity")
                            .and_then(Value::as_str)
                            .unwrap_or("?");
                        return Err(format!("move {identity}: {got:?} != {answered:?}").into());
                    }
                }
                expected_revision = step
                    .get("revision")
                    .and_then(Value::as_u64)
                    .unwrap_or(expected_revision);
            }
            "describe" => {
                let got = engine.describe(CARD)?.unwrap_or(Value::Null);
                let want = step.get("state").cloned().unwrap_or(Value::Null);
                if got != want {
                    let label = step.get("label").and_then(Value::as_str).unwrap_or("?");
                    return Err(format!("describe {label}: {got} != {want}").into());
                }
            }
            "runEnded" => {
                let got = engine.run_ended(&run_end_of(step)?)?;
                let want = step.get("result").cloned().unwrap_or(Value::Null);
                if Value::Bool(got) != want {
                    return Err(format!("runEnded: {got} != {want}").into());
                }
            }
            "runPaused" => engine.run_paused(&run_pause_of(step)?)?,
            "cardDeleted" => engine.card_deleted(CARD)?,
            other => return Err(format!("unknown journal step {other:?}").into()),
        }
    }
    assert_eq!(
        recorded.requests.borrow().first(),
        Some(&expected_first_request),
        "the transition adapter receives the fixture's initial planning move request"
    );
    Ok(())
}
