//! Replays the transition service (`FactoryTransitionService`) over the captured JS scenarios
//! (`tests/fixtures/transition_service.json`): the result and the commit each request produces.

use std::cell::RefCell;

use factory_board_workflow::transition::service::{
    InstalledBoard, TransitionCall, TransitionService,
};
use factory_board_workflow::transition::store::{
    CommitInput, TransitionResult, TransitionStore, WorkItem,
};
use factory_board_workflow::transition::{
    Ingress, TransitionActor, TransitionBoard, TransitionRequest,
};
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/transition_service.json");
const SCENARIOS: usize = 5;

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
    let ingress = value.get("ingress").ok_or("missing ingress")?;
    let request = TransitionRequest {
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
    };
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
        completed_tool: value
            .get("completedTool")
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

/// An in-memory store that records each commit as the JS store receives it.
struct MemoryStore {
    items: RefCell<Vec<WorkItem>>,
    commits: RefCell<Vec<Value>>,
    run_in_flight: bool,
}

impl TransitionStore for MemoryStore {
    fn result_by_ingress(&self, _identity: &str) -> Option<TransitionResult> {
        None
    }

    fn get(&self, work_item_id: &str) -> Option<WorkItem> {
        self.items
            .borrow()
            .iter()
            .find(|item| item.id == work_item_id)
            .cloned()
    }

    fn commit(&self, input: CommitInput) -> Option<TransitionResult> {
        let json = input.to_json();
        self.commits.borrow_mut().push(json);
        let mut items = self.items.borrow_mut();
        let item = items
            .iter_mut()
            .find(|item| item.id == input.work_item_id)?;
        Some(match &input.evaluation {
            factory_board_workflow::transition::evaluation::Evaluation::Accepted {
                accepted_intent: _,
                decisions,
            } => {
                item.revision += 1;
                item.stages = vec![input.destination_stage.clone()];
                TransitionResult::Accepted {
                    transition_id: input.transition_id.clone(),
                    item_id: input.work_item_id.clone(),
                    revision: item.revision,
                    stage: input.destination_stage.clone(),
                    decisions: decisions.iter().map(|d| d.to_json()).collect(),
                }
            }
            factory_board_workflow::transition::evaluation::Evaluation::Rejected {
                code,
                reason,
            } => TransitionResult::Rejected(factory_board_workflow::transition::rejection(
                &input.transition_id,
                &input.work_item_id,
                code,
                reason,
            )),
        })
    }

    fn card_busy(&self, _work_item_id: &str) -> bool {
        self.run_in_flight
    }
}

fn replay_scenario(scenario: &Value, boards_json: &Value) -> Result<(), String> {
    let name = str_field(scenario, "name")?;
    let input = scenario.get("input").ok_or("missing input")?;
    let mut boards = Vec::new();
    for id in input
        .get("boards")
        .and_then(Value::as_array)
        .ok_or("boards")?
    {
        let id = id.as_str().ok_or("board id")?;
        let board =
            TransitionBoard::from_json(boards_json.get(id).ok_or(format!("no board {id}"))?)?;
        boards.push(InstalledBoard {
            board,
            policy: None,
        });
    }
    let items: Vec<WorkItem> = serde_json::from_value(input.get("items").cloned().ok_or("items")?)
        .map_err(|e| e.to_string())?;
    let store = MemoryStore {
        items: RefCell::new(items),
        commits: RefCell::new(Vec::new()),
        run_in_flight: input
            .get("runInFlight")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    };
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
fn first_scenarios_match_js() -> Result<(), String> {
    let fixture: Value = serde_json::from_str(FIXTURE).map_err(|e| e.to_string())?;
    let boards = fixture.get("boards").ok_or("boards")?;
    let scenarios = fixture
        .get("scenarios")
        .and_then(Value::as_array)
        .ok_or("scenarios")?;
    for scenario in scenarios.iter().take(SCENARIOS) {
        replay_scenario(scenario, boards)?;
    }
    Ok(())
}
