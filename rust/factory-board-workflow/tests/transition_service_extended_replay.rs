//! Replays extended transition service scenarios (auto-approval, PR rejection, audit)
//! captured from the original JS FactoryTransitionService.

use std::cell::RefCell;
use std::collections::HashMap;

use factory_board_workflow::transition::actor::TransitionActor;
use factory_board_workflow::transition::board::{Phase, PhaseKind, TransitionBoard};
use factory_board_workflow::transition::rejection::Rejection;
use factory_board_workflow::transition::request::{Ingress, TransitionRequest};
use factory_board_workflow::transition::service::{
    InstalledBoard, TransitionCall, TransitionService,
};
use factory_board_workflow::transition::store::{
    BusyQuery, CommitInput, TransitionResult, TransitionStore, WorkItem,
};
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("fixtures/transition_service_extended.json");

fn str_field<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

fn u64_field(value: &Value, key: &str) -> u64 {
    value.get(key).and_then(Value::as_u64).unwrap_or(0)
}

fn test_board() -> TransitionBoard {
    TransitionBoard {
        id: "work".to_owned(),
        name: "Work".to_owned(),
        initial_phase: "intake".to_owned(),
        phases: vec![
            (
                "intake".to_owned(),
                Phase {
                    kind: PhaseKind::Resting,
                    name: "intake".to_owned(),
                    context: None,
                    tools: vec![],
                    exit_tool: None,
                    exit_tool_auto_approve: false,
                    exit_tool_auto_approve_when: None,
                    skill: None,
                    instructions: None,
                    goal: None,
                },
            ),
            (
                "planning".to_owned(),
                Phase {
                    kind: PhaseKind::Working,
                    name: "planning".to_owned(),
                    context: Some("work".to_owned()),
                    tools: vec![],
                    exit_tool: Some("submit_plan".to_owned()),
                    exit_tool_auto_approve: false,
                    exit_tool_auto_approve_when: None,
                    skill: Some("factory-plan".to_owned()),
                    instructions: None,
                    goal: None,
                },
            ),
            (
                "execute".to_owned(),
                Phase {
                    kind: PhaseKind::Working,
                    name: "execute".to_owned(),
                    context: Some("work".to_owned()),
                    tools: vec![],
                    exit_tool: Some("submit_build".to_owned()),
                    exit_tool_auto_approve: false,
                    exit_tool_auto_approve_when: None,
                    skill: Some("factory-build".to_owned()),
                    instructions: None,
                    goal: None,
                },
            ),
            (
                "pr-review".to_owned(),
                Phase {
                    kind: PhaseKind::Resting,
                    name: "pr-review".to_owned(),
                    context: None,
                    tools: vec![],
                    exit_tool: None,
                    exit_tool_auto_approve: false,
                    exit_tool_auto_approve_when: None,
                    skill: None,
                    instructions: None,
                    goal: None,
                },
            ),
            (
                "done".to_owned(),
                Phase {
                    kind: PhaseKind::Resting,
                    name: "done".to_owned(),
                    context: None,
                    tools: vec![],
                    exit_tool: None,
                    exit_tool_auto_approve: false,
                    exit_tool_auto_approve_when: None,
                    skill: None,
                    instructions: None,
                    goal: None,
                },
            ),
            (
                "canceled".to_owned(),
                Phase {
                    kind: PhaseKind::Resting,
                    name: "canceled".to_owned(),
                    context: None,
                    tools: vec![],
                    exit_tool: None,
                    exit_tool_auto_approve: false,
                    exit_tool_auto_approve_when: None,
                    skill: None,
                    instructions: None,
                    goal: None,
                },
            ),
        ],
        transitions: vec![
            (
                "intake".to_owned(),
                vec![
                    "planning".to_owned(),
                    "pr-review".to_owned(),
                    "done".to_owned(),
                    "canceled".to_owned(),
                ],
            ),
            (
                "planning".to_owned(),
                vec![
                    "execute".to_owned(),
                    "intake".to_owned(),
                    "done".to_owned(),
                    "canceled".to_owned(),
                ],
            ),
            (
                "execute".to_owned(),
                vec![
                    "pr-review".to_owned(),
                    "planning".to_owned(),
                    "done".to_owned(),
                    "canceled".to_owned(),
                ],
            ),
            (
                "pr-review".to_owned(),
                vec![
                    "execute".to_owned(),
                    "intake".to_owned(),
                    "done".to_owned(),
                    "canceled".to_owned(),
                ],
            ),
        ],
        source_closed: None,
    }
}

struct MemoryStore {
    items: RefCell<HashMap<String, WorkItem>>,
}

impl MemoryStore {
    fn new() -> Self {
        MemoryStore {
            items: RefCell::new(HashMap::new()),
        }
    }
}

impl TransitionStore for MemoryStore {
    fn get(&self, _org_id: &str, id: &str) -> Option<WorkItem> {
        self.items.borrow().get(id).cloned()
    }

    fn commit(&self, input: CommitInput) -> Option<TransitionResult> {
        let mut items = self.items.borrow_mut();
        let item = items.get(&input.work_item_id).cloned();
        if let Some(mut item) = item {
            if input.expected_revision != item.revision {
                return Some(TransitionResult::Rejected(Rejection {
                    transition_id: input.transition_id.clone(),
                    item_id: input.work_item_id.clone(),
                    code: "stale".to_owned(),
                    reason: "stale".to_owned(),
                }));
            }
            if let factory_board_workflow::transition::evaluation::Evaluation::Rejected {
                code,
                reason,
            } = &input.evaluation
            {
                return Some(TransitionResult::Rejected(Rejection {
                    transition_id: input.transition_id,
                    item_id: input.work_item_id,
                    code: code.clone(),
                    reason: reason.clone(),
                }));
            }
            let revision = item.revision + 1;
            item.stages = vec![input.destination_stage.clone()];
            item.revision = revision;
            items.insert(input.work_item_id.clone(), item);
            Some(TransitionResult::Accepted {
                transition_id: input.transition_id,
                item_id: input.work_item_id,
                revision,
                stage: input.destination_stage,
                decisions: vec![],
            })
        } else {
            None
        }
    }

    fn result_by_ingress(
        &self,
        _org_id: &str,
        _project_id: &str,
        _identity: &str,
    ) -> Option<TransitionResult> {
        None
    }

    fn card_busy(&self, _query: &BusyQuery<'_>) -> bool {
        false
    }
}

fn actor_from_json(value: &Value) -> TransitionActor {
    let id = str_field(value, "id");
    let kind = str_field(value, "type");
    match kind {
        "human" => TransitionActor::Human { id: id.to_owned() },
        "system" => TransitionActor::System { id: id.to_owned() },
        "agent" => TransitionActor::Agent {
            binding_id: id.to_owned(),
            role: "".to_owned(),
        },
        "github" => TransitionActor::Github {
            login: id.to_owned(),
        },
        "gitlab" => TransitionActor::Gitlab {
            username: id.to_owned(),
        },
        _ => TransitionActor::System { id: id.to_owned() },
    }
}

fn request_from_json(value: &Value) -> TransitionRequest {
    let binding = json!({});
    let ingress_value = value.get("ingress").unwrap_or(&binding);
    let actor = actor_from_json(value.get("actor").unwrap_or(&binding));
    TransitionRequest {
        board: str_field(value, "board").to_owned(),
        stage: str_field(value, "stage").to_owned(),
        expected_revision: u64_field(value, "expectedRevision"),
        actor,
        ingress: Ingress {
            identity: str_field(ingress_value, "identity").to_owned(),
            transition_id: None,
            kind: str_field(ingress_value, "type").to_owned(),
        },
        cause: None,
        event_route: false,
        initial_entry: false,
        reenter: false,
        to_board: value
            .get("toBoard")
            .and_then(Value::as_str)
            .map(str::to_owned),
    }
}

#[test]
fn extended_transition_scenarios_match_js() -> Result<(), String> {
    let fixture: Value = serde_json::from_str(FIXTURE).map_err(|e| e.to_string())?;
    let scenarios = fixture
        .get("scenarios")
        .and_then(Value::as_array)
        .ok_or("fixture has no scenarios")?;

    for scenario in scenarios {
        let name = str_field(scenario, "name");
        let item_value = scenario.get("item").ok_or("scenario has no item")?;
        let request_value = scenario.get("request").ok_or("scenario has no request")?;
        let input_value = scenario.get("input").ok_or("scenario has no input")?;
        let expect_accepted = scenario
            .get("expectAccepted")
            .and_then(Value::as_bool)
            .ok_or("scenario has no expectAccepted")?;

        let store = MemoryStore::new();

        let item = WorkItem {
            id: str_field(item_value, "id").to_owned(),
            board: Some("work".to_owned()),
            title: str_field(item_value, "title").to_owned(),
            stages: item_value
                .get("stages")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
            revision: u64_field(item_value, "revision"),
            metadata: json!({}),
            external_source: json!(null),
            parent_work_item_id: json!(null),
            work_item: json!(null),
            accepted_at: json!(null),
            autonomy_armed_at: json!(null),
            triage_type: json!(null),
            stage_history: json!(null),
        };
        let work_item_id = item.id.clone();
        store.items.borrow_mut().insert(work_item_id.clone(), item);

        let board = test_board();
        let boards = vec![InstalledBoard {
            board,
            policy: None,
        }];
        let mint_id = || "test-id".to_owned();
        let service = TransitionService::new(boards, &store, &mint_id);

        let request = request_from_json(request_value);
        let call = TransitionCall {
            org_id: str_field(input_value, "orgId").to_owned(),
            factory_project_id: str_field(input_value, "factoryProjectId").to_owned(),
            work_item_id,
            request,
            causal_chain: vec![],
            plan_approved: input_value
                .get("planApproved")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            plans_auto_approved: input_value
                .get("plansAutoApproved")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            completed_tool: input_value
                .get("completedTool")
                .and_then(Value::as_str)
                .map(str::to_owned),
            run_interrupted: false,
            route_filing: input_value
                .get("routeFiling")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            untrusted_pull_request_event: input_value
                .get("untrustedPullRequestEvent")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        };

        let result = service.transition(call);
        let actual_accepted = matches!(result, TransitionResult::Accepted { .. });

        assert_eq!(
            expect_accepted,
            actual_accepted,
            "Scenario '{}' expected {} but got {}",
            name,
            if expect_accepted {
                "accepted"
            } else {
                "rejected"
            },
            if actual_accepted {
                "accepted"
            } else {
                "rejected"
            }
        );
    }
    Ok(())
}
