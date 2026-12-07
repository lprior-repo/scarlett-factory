//! Replays journals captured from the original board engine (`workflow-engine.js`).
//! The transition service, board lookup, and run store are fakes fed with the
//! captured answers; the run state and `describe` outputs come from this crate.

use std::cell::RefCell;
use std::collections::BTreeMap;

use factory_board_workflow::{
    AutoStart, Board, Boards, Engine, MoveRequest, RunStore, Transitions, WorkItems,
};
use mastra_contracts::factory_board_run::Actor;
use serde_json::{Map, Value};

const JOURNAL: &str = include_str!("fixtures/board_engine_journal.json");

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

/// Answers each move with the result the original service returned.
struct Recorded(RefCell<Vec<Result<Value, String>>>);
impl Transitions for Recorded {
    fn transition(&self, _request: &MoveRequest) -> Result<Value, String> {
        self.0.borrow_mut().remove(0)
    }
}

#[derive(Default)]
struct Store(RefCell<BTreeMap<String, Value>>);
impl RunStore for Store {
    fn get(&self, run_id: &str) -> Result<Option<Value>, String> {
        Ok(self.0.borrow().get(run_id).cloned())
    }
    fn put(&self, run_id: &str, payload: Value) -> Result<(), String> {
        self.0.borrow_mut().insert(run_id.to_owned(), payload);
        Ok(())
    }
}

/// The captured scenarios never reach the auto-start check (no autonomous
/// non-human move into a working phase), so any call here is a failure.
struct NoAutoStart;
impl AutoStart for NoAutoStart {
    fn starts_in_auto_phase(&self, _: &Board, _: &Value, _: &Value) -> Result<bool, String> {
        Err("auto-start was not expected in captured scenarios".to_owned())
    }
}

fn board_from_facts(facts: &Value) -> Result<Board, String> {
    let id = facts
        .get("id")
        .and_then(Value::as_str)
        .ok_or("boardFacts.id")?;
    let phases: Map<String, Value> = facts
        .get("phasesRaw")
        .and_then(Value::as_object)
        .cloned()
        .ok_or("boardFacts.phasesRaw")?;
    Ok(Board::new(id, phases))
}

fn actor_of(call: &Value) -> Result<Actor, String> {
    match call.pointer("/args/0/actor/type").and_then(Value::as_str) {
        Some("human") => Ok(Actor::Human),
        Some("agent") => Ok(Actor::Agent),
        Some("other") => Ok(Actor::Other),
        other => Err(format!("unknown actor {other:?}")),
    }
}

fn request_of(call: &Value) -> Result<MoveRequest, String> {
    let arg = call.pointer("/args/0").ok_or("requestMove args")?;
    let text = |key: &str| {
        arg.get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| format!("missing {key}"))
    };
    Ok(MoveRequest {
        org_id: text("orgId")?,
        factory_project_id: text("factoryProjectId")?,
        work_item_id: text("workItemId")?,
        board: text("board")?,
        stage: text("stage")?,
        expected_revision: arg
            .get("expectedRevision")
            .and_then(Value::as_u64)
            .ok_or("expectedRevision")?,
        actor: actor_of(call)?,
    })
}

fn run_scenario(scenario: &Value, facts: &Value) -> Result<usize, String> {
    let journal = scenario
        .get("journal")
        .and_then(Value::as_array)
        .ok_or("journal")?;
    let name = scenario.get("name").and_then(Value::as_str).unwrap_or("?");
    let initial = scenario.get("initial").cloned().unwrap_or(Value::Null);
    let card_id = initial
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("card-1")
        .to_owned();
    let items = Items(RefCell::new(BTreeMap::new()));
    if !initial.is_null() {
        items
            .0
            .borrow_mut()
            .insert(card_id.clone(), initial.clone());
    }
    let store = Store::default();
    let boards = Board0(board_from_facts(facts)?);
    let mut checked = 0;
    for entry in journal {
        let op = entry.get("op").and_then(Value::as_str).unwrap_or("");
        let stages = entry.get("stages").cloned();
        let revision = entry.get("revision").cloned();
        if let Some(item) = items
            .0
            .borrow_mut()
            .get_mut(&card_id)
            .and_then(Value::as_object_mut)
        {
            if let Some(stages) = stages {
                item.insert("stages".to_owned(), stages);
            }
            if let Some(revision) = revision {
                item.insert("revision".to_owned(), revision);
            }
        }
        let expected_result = entry.get("result").cloned().unwrap_or(Value::Null);
        let expected_describe = entry.get("describe").cloned().unwrap_or(Value::Null);
        let expected_run = entry.pointer("/run/payload").cloned();
        if op.starts_with("requestMove") {
            let call = entry.get("call").ok_or("call")?;
            let request = request_of(call)?;
            let answered = if expected_result.get("error").is_some() {
                Err(expected_result
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned())
            } else {
                Ok(expected_result.clone())
            };
            let engine = Engine {
                work_items: &items,
                boards: &boards,
                transitions: &Recorded(RefCell::new(vec![answered.clone()])),
                store: &store,
                auto_start: &NoAutoStart,
            };
            let got = engine.request_move(&request);
            match (&answered, &got) {
                (Err(want), Err(have)) if want == have => {}
                (Ok(want), Ok(have)) if want == have => {}
                _ => return Err(format!("{name}/{op}: result {got:?} != {answered:?}")),
            }
        }
        let engine = Engine {
            work_items: &items,
            boards: &boards,
            transitions: &Recorded(RefCell::new(vec![])),
            store: &store,
            auto_start: &NoAutoStart,
        };
        let describe = engine.describe(&card_id)?.unwrap_or(Value::Null);
        if describe != expected_describe {
            return Err(format!(
                "{name}/{op}: describe {describe} != {expected_describe}"
            ));
        }
        let stored = store.get(&mastra_contracts::factory_board_run::board_run_id(&card_id))?;
        if stored != expected_run {
            return Err(format!("{name}/{op}: run {stored:?} != {expected_run:?}"));
        }
        checked += 1;
    }
    Ok(checked)
}

#[test]
fn move_path_matches_captured_original_journal() -> Result<(), String> {
    let root: Value = serde_json::from_str(JOURNAL).map_err(|e| e.to_string())?;
    let facts = root.get("boardFacts").ok_or("boardFacts")?;
    let mut scenarios = 0;
    for scenario in root
        .get("scenarios")
        .and_then(Value::as_array)
        .ok_or("scenarios")?
    {
        let ops_supported = scenario
            .get("journal")
            .and_then(Value::as_array)
            .is_some_and(|entries| {
                entries.iter().all(|e| {
                    let op = e.get("op").and_then(Value::as_str).unwrap_or("");
                    op.starts_with("requestMove") || op.starts_with("describe")
                })
            });
        if !ops_supported {
            continue;
        }
        run_scenario(scenario, facts)?;
        scenarios += 1;
    }
    if scenarios == 0 {
        return Err("no supported scenarios replayed".to_owned());
    }
    Ok(())
}
