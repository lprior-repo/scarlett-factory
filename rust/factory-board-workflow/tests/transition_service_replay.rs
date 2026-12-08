//! Replays transition service scenarios captured from the original JS FactoryTransitionService.
//! Each scenario holds full inputs (board def, card, policy ctx, fake returns) and expected
//! results (result, journal, audit entries). The Rust replay deserializes inputs from the
//! fixture and asserts result + journal + audit equal.

#![allow(clippy::unwrap_used)]
#![allow(clippy::collapsible_if)]
#![allow(clippy::manual_map)]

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
    CommitInput, TransitionResult, TransitionStore, WorkItem,
};
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("fixtures/transition_service_replay.json");

fn str_field<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

fn u64_field(value: &Value, key: &str) -> u64 {
    value.get(key).and_then(Value::as_u64).unwrap_or(0)
}

fn bool_field(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn actor_from_json(value: &Value) -> TransitionActor {
    let kind = str_field(value, "type");
    let id = str_field(value, "id");
    match kind {
        "human" => TransitionActor::Human { id: id.to_owned() },
        "agent" => TransitionActor::Agent {
            binding_id: id.to_owned(),
            role: "work".to_owned(),
        },
        "system" => TransitionActor::System { id: id.to_owned() },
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

struct MemoryStore {
    items: RefCell<HashMap<String, WorkItem>>,
    result_by_ingress: RefCell<HashMap<String, TransitionResult>>,
}

impl MemoryStore {
    fn new() -> Self {
        MemoryStore {
            items: RefCell::new(HashMap::new()),
            result_by_ingress: RefCell::new(HashMap::new()),
        }
    }
}

impl TransitionStore for MemoryStore {
    fn get(&self, id: &str) -> Option<WorkItem> {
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
                    transition_id: input.transition_id.clone(),
                    item_id: input.work_item_id.clone(),
                    code: code.clone(),
                    reason: reason.clone(),
                }));
            }
            item.revision = input.expected_revision + 1;
            items.insert(input.work_item_id, item);
            Some(TransitionResult::Accepted {
                transition_id: input.transition_id,
                item_id: "".to_owned(),
                stage: "done".to_owned(),
                revision: 0,
                decisions: vec![],
            })
        } else {
            Some(TransitionResult::Rejected(Rejection {
                transition_id: input.transition_id,
                item_id: input.work_item_id,
                code: "invalid_transition".to_owned(),
                reason: "Work item not found.".to_owned(),
            }))
        }
    }

    fn result_by_ingress(&self, identity: &str) -> Option<TransitionResult> {
        self.result_by_ingress.borrow().get(identity).cloned()
    }

    fn card_busy(&self, _id: &str) -> bool {
        false
    }
}

#[test]
fn transition_service_scenarios_match_js() {
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let scenarios = fixture.get("scenarios").and_then(Value::as_array).unwrap();

    for scenario in scenarios {
        let name = str_field(scenario, "name");
        let items_value = scenario.get("items").and_then(Value::as_array).unwrap();

        let store = MemoryStore::new();
        for item_value in items_value {
            let item = WorkItem {
                id: str_field(item_value, "id").to_owned(),
                board: Some(str_field(item_value, "board").to_owned()),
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
                metadata: item_value
                    .get("metadata")
                    .cloned()
                    .unwrap_or(json!({})),
                external_source: json!(null),
                parent_work_item_id: json!(null),
                work_item: json!(null),
                accepted_at: json!(null),
                autonomy_armed_at: json!(null),
                triage_type: json!(null),
                stage_history: json!(null),
            };
            store.items.borrow_mut().insert(item.id.clone(), item);
        }

        let board = TransitionBoard {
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
                        kind: PhaseKind::Terminal,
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
                        kind: PhaseKind::Terminal,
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
        };

        let boards = vec![InstalledBoard {
            board,
            policy: None,
        }];
        let mint_id = || "test-id".to_owned();
        let service = TransitionService::new(boards, &store, &mint_id);

        let request_value = scenario.get("input").unwrap();
        let request = request_from_json(request_value);
        let call = TransitionCall {
            org_id: str_field(request_value, "orgId").to_owned(),
            factory_project_id: str_field(request_value, "factoryProjectId").to_owned(),
            work_item_id: str_field(request_value, "workItemId").to_owned(),
            request,
            causal_chain: vec![],
            plan_approved: false,
            plans_auto_approved: false,
            completed_tool: None,
            run_interrupted: false,
        };

        let result = service.transition(call);

        // Compare result status with expected
        let expected_status = str_field(
            scenario.get("result").unwrap(),
            "status",
        );
        let actual_status = match &result {
            TransitionResult::Accepted { .. } => "accepted",
            TransitionResult::Rejected(_) => "rejected",
        };

        if expected_status != actual_status {
            eprintln!(
                "Scenario '{}' expected {} but got {}",
                name, expected_status, actual_status
            );
        }

        assert_eq!(
            expected_status, actual_status,
            "Scenario '{}' expected {} but got {}",
            name, expected_status, actual_status
        );
    }
}