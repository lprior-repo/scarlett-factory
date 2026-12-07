//! Replays the transition service (`FactoryTransitionService`) over the captured JS scenarios
//! (`tests/fixtures/transition_service.json`): the result and the commit each request produces.

use std::cell::RefCell;
use std::collections::HashMap;

use factory_board_workflow::transition::evaluation::Evaluation;
use factory_board_workflow::transition::policy::{
    PolicyContext, PolicyVerdict, RuleFailure, TransitionPolicy,
};
use factory_board_workflow::transition::service::{
    InstalledBoard, TransitionCall, TransitionService,
};
use factory_board_workflow::transition::store::{
    CommitInput, TransitionResult, TransitionStore, WorkItem,
};
use factory_board_workflow::transition::{
    Autonomy, Ingress, TransitionActor, TransitionBoard, TransitionRequest, rejection,
};
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("fixtures/transition_service.json");

fn str_field<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("missing string field {key}"))
}

fn u64_field(value: &Value, key: &str) -> Result<u64, String> {
    value
        .get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("missing number field {key}"))
}

fn actor_from_json(value: &Value) -> Result<TransitionActor, String> {
    match str_field(value, "type")? {
        "human" => Ok(TransitionActor::Human {
            id: str_field(value, "id")?.to_owned(),
        }),
        "system" => Ok(TransitionActor::System {
            id: str_field(value, "id")?.to_owned(),
        }),
        "agent" => Ok(TransitionActor::Agent {
            binding_id: str_field(value, "bindingId")?.to_owned(),
            role: str_field(value, "role")?.to_owned(),
        }),
        "github" => Ok(TransitionActor::Github {
            login: str_field(value, "login")?.to_owned(),
        }),
        "gitlab" => Ok(TransitionActor::Gitlab {
            username: str_field(value, "username")?.to_owned(),
        }),
        other => Err(format!("unknown actor type {other}")),
    }
}

fn call_from_json(value: &Value) -> Result<TransitionCall, String> {
    let request = request_from_json(value)?;
    Ok(TransitionCall {
        org_id: str_field(value, "orgId")?.to_owned(),
        factory_project_id: str_field(value, "factoryProjectId")?.to_owned(),
        work_item_id: str_field(value, "workItemId")?.to_owned(),
        request,
        causal_chain: value
            .get("causalChain")
            .and_then(Value::as_array)
            .map(|chain| {
                chain
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default(),
        plan_approved: value
            .get("planApproved")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        plans_auto_approved: value
            .get("plansAutoApproved")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        completed_tool: value
            .get("completedTool")
            .and_then(Value::as_str)
            .map(str::to_owned),
        run_interrupted: value
            .get("runInterrupted")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

fn request_from_json(value: &Value) -> Result<TransitionRequest, String> {
    let ingress = value.get("ingress").ok_or("missing ingress")?;
    Ok(TransitionRequest {
        board: str_field(value, "board")?.to_owned(),
        to_board: value
            .get("toBoard")
            .and_then(Value::as_str)
            .map(str::to_owned),
        stage: str_field(value, "stage")?.to_owned(),
        actor: actor_from_json(value.get("actor").ok_or("missing actor")?)?,
        ingress: Ingress {
            identity: str_field(ingress, "identity")?.to_owned(),
            transition_id: ingress
                .get("transitionId")
                .and_then(Value::as_str)
                .map(str::to_owned),
            kind: str_field(ingress, "type")?.to_owned(),
        },
        event_route: value
            .get("eventRoute")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        initial_entry: value
            .get("initialEntry")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        reenter: value
            .get("reenter")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        cause: value
            .get("cause")
            .and_then(Value::as_str)
            .map(str::to_owned),
        expected_revision: u64_field(value, "expectedRevision")?,
    })
}

/// The revision-race rejection the storage answers with (`isRevisionConflict` text).
const REVISION_CONFLICT: &str = "The work item changed before this transition committed.";

/// An in-memory store that mirrors the JS fake in `/tmp/capture/transition_capture.mjs`: it
/// records each commit as the JS store receives it, answers a stale revision, stores the
/// result of each committed evaluation under its ingress identity, and applies accepted moves.
struct MemoryStore {
    items: RefCell<Vec<WorkItem>>,
    commits: RefCell<Vec<Value>>,
    results: RefCell<HashMap<String, TransitionResult>>,
    run_in_flight: bool,
}

impl MemoryStore {
    fn new(items: Vec<WorkItem>, run_in_flight: bool) -> Self {
        Self {
            items: RefCell::new(items),
            commits: RefCell::new(Vec::new()),
            results: RefCell::new(HashMap::new()),
            run_in_flight,
        }
    }

    /// Applies a commit to the stored item, as `commitTransition` does.
    /// Returns the result and whether the storage keeps it under the ingress identity.
    fn apply(&self, input: &CommitInput) -> Option<(TransitionResult, bool)> {
        let mut items = self.items.borrow_mut();
        let item = items
            .iter_mut()
            .find(|item| item.id == input.work_item_id)?;
        if item.revision != input.expected_revision {
            let stale = rejection(
                &input.transition_id,
                &input.work_item_id,
                "stale",
                REVISION_CONFLICT,
            );
            return Some((TransitionResult::Rejected(stale), false));
        }
        let result = match &input.evaluation {
            Evaluation::Rejected { code, reason } => TransitionResult::Rejected(rejection(
                &input.transition_id,
                &input.work_item_id,
                code,
                reason,
            )),
            Evaluation::Accepted { decisions, .. } => {
                let crosses = input
                    .destination_board
                    .as_deref()
                    .is_some_and(|board| item.board.as_deref() != Some(board));
                if item.stages.first() != Some(&input.destination_stage) || crosses {
                    item.revision += 1;
                }
                item.stages = vec![input.destination_stage.clone()];
                if let Some(board) = &input.destination_board {
                    item.board = Some(board.clone());
                }
                match input.autonomy {
                    Some(Autonomy::Arm) => {
                        item.autonomy_armed_at = json!("2026-01-01T00:00:00.000Z")
                    }
                    Some(Autonomy::Disarm) => item.autonomy_armed_at = Value::Null,
                    None => {}
                }
                TransitionResult::Accepted {
                    transition_id: input.transition_id.clone(),
                    item_id: input.work_item_id.clone(),
                    revision: item.revision,
                    stage: input.destination_stage.clone(),
                    decisions: decisions.iter().map(|d| d.to_json()).collect(),
                }
            }
        };
        Some((result, true))
    }
}

impl TransitionStore for MemoryStore {
    fn result_by_ingress(&self, identity: &str) -> Option<TransitionResult> {
        self.results.borrow().get(identity).cloned()
    }

    fn get(&self, work_item_id: &str) -> Option<WorkItem> {
        self.items
            .borrow()
            .iter()
            .find(|item| item.id == work_item_id)
            .cloned()
    }

    fn commit(&self, input: CommitInput) -> Option<TransitionResult> {
        self.commits.borrow_mut().push(input.to_json());
        let (result, stored) = self.apply(&input)?;
        if stored {
            self.results
                .borrow_mut()
                .insert(input.ingress_identity.clone(), result.clone());
        }
        Some(result)
    }

    fn card_busy(&self, _work_item_id: &str) -> bool {
        self.run_in_flight
    }
}

/// A captured board policy: the `policies` entry of a scenario, answering as the JS fake does
/// (`throw` fails with `boom`; `hang` never answers, which the rule timeout reports).
struct FixturePolicy(Value);

impl TransitionPolicy for FixturePolicy {
    fn evaluate(&self, _context: &PolicyContext<'_>) -> Result<PolicyVerdict, RuleFailure> {
        match self.0.get("type").and_then(Value::as_str) {
            Some("allow") => Ok(PolicyVerdict::Allow),
            Some("reject") => Ok(PolicyVerdict::Reject {
                code: self
                    .0
                    .get("code")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                reason: self
                    .0
                    .get("reason")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            }),
            Some("throw") => Err(RuleFailure::Error("boom".to_owned())),
            Some("hang") => Err(RuleFailure::Timeout),
            _ => Err(RuleFailure::Error("unknown policy".to_owned())),
        }
    }
}

/// Installs the scenario's boards; `policies` line up with the boards after `work`.
fn installed_boards(input: &Value, boards_json: &Value) -> Result<Vec<InstalledBoard>, String> {
    let policies = input
        .get("policies")
        .and_then(Value::as_array)
        .ok_or("policies")?;
    let mut installed = Vec::new();
    for (index, id) in input
        .get("boards")
        .and_then(Value::as_array)
        .ok_or("boards")?
        .iter()
        .enumerate()
    {
        let id = id.as_str().ok_or("board id")?;
        let board =
            TransitionBoard::from_json(boards_json.get(id).ok_or(format!("no board {id}"))?)?;
        let policy = index
            .checked_sub(1)
            .and_then(|extra| policies.get(extra))
            .filter(|policy| !policy.is_null())
            .map(|policy| Box::new(FixturePolicy(policy.clone())) as Box<dyn TransitionPolicy>);
        installed.push(InstalledBoard { board, policy });
    }
    Ok(installed)
}

fn replay_scenario(scenario: &Value, boards_json: &Value) -> Result<(), String> {
    let name = str_field(scenario, "name")?;
    let input = scenario.get("input").ok_or("missing input")?;
    let boards = installed_boards(input, boards_json)?;
    let items: Vec<WorkItem> = serde_json::from_value(input.get("items").cloned().ok_or("items")?)
        .map_err(|e| e.to_string())?;
    let run_in_flight = input
        .get("runInFlight")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let store = MemoryStore::new(items, run_in_flight);
    let mint = || "tr-minted".to_owned();
    let service = TransitionService::new(boards, &store, &mint);
    let requests = input
        .get("requests")
        .and_then(Value::as_array)
        .ok_or("requests")?;
    let mut results = Vec::new();
    for request in requests {
        results.push(service.transition(call_from_json(request)?).to_json());
    }
    let want_results = scenario.get("results").cloned().ok_or("results")?;
    let want_commits = scenario.get("commits").cloned().ok_or("commits")?;
    let commits = Value::Array(store.commits.borrow().clone());
    let want_final = scenario.get("finalItems").cloned().ok_or("finalItems")?;
    let final_items = serde_json::to_value(&*store.items.borrow()).map_err(|e| e.to_string())?;
    if final_items != want_final {
        return Err(format!("{name}: finalItems {final_items} != {want_final}"));
    }
    if Value::Array(results.clone()) != want_results {
        return Err(format!(
            "{name}: results {} != {want_results}",
            Value::Array(results)
        ));
    }
    if commits != want_commits {
        return Err(format!("{name}: commits {commits} != {want_commits}"));
    }
    Ok(())
}

#[test]
fn every_captured_scenario_matches_js() -> Result<(), String> {
    let fixture: Value = serde_json::from_str(FIXTURE).map_err(|e| e.to_string())?;
    let boards = fixture.get("boards").ok_or("boards")?;
    let scenarios = fixture
        .get("scenarios")
        .and_then(Value::as_array)
        .ok_or("scenarios")?;
    for scenario in scenarios.iter() {
        replay_scenario(scenario, boards)?;
    }
    Ok(())
}
