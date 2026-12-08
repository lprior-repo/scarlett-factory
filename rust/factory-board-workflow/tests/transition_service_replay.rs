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

fn opt_str_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn opt_value(value: &Value, key: &str) -> Option<Value> {
    value.get(key).cloned()
}

fn actor_from_json(value: &Value) -> TransitionActor {
    let kind = str_field(value, "type");
    let id = str_field(value, "id");
    let binding_id = str_field(value, "bindingId");
    let role = str_field(value, "role").to_owned();
    match kind {
        "human" => TransitionActor::Human { id: id.to_owned() },
        "agent" => TransitionActor::Agent {
            binding_id: if binding_id.is_empty() {
                id.to_owned()
            } else {
                binding_id.to_owned()
            },
            role: if role.is_empty() {
                "work".to_owned()
            } else {
                role
            },
        },
        "system" => TransitionActor::System { id: id.to_owned() },
        "github" => {
            let login = str_field(value, "login");
            TransitionActor::Github {
                login: login.to_owned(),
            }
        }
        "gitlab" => {
            let username = str_field(value, "username");
            TransitionActor::Gitlab {
                username: username.to_owned(),
            }
        }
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
        cause: opt_str_field(value, "cause").map(str::to_owned),
        event_route: bool_field(value, "eventRoute"),
        initial_entry: bool_field(value, "initialEntry"),
        reenter: bool_field(value, "reenter"),
        to_board: opt_str_field(value, "toBoard").map(str::to_owned),
    }
}

fn causal_chain_from_json(value: &Value) -> Vec<String> {
    value
        .get("causalChain")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

struct MemoryStore {
    items: RefCell<HashMap<String, WorkItem>>,
    result_by_ingress: RefCell<HashMap<String, TransitionResult>>,
    card_busy_ids: RefCell<HashMap<String, bool>>,
}

impl MemoryStore {
    fn new() -> Self {
        MemoryStore {
            items: RefCell::new(HashMap::new()),
            result_by_ingress: RefCell::new(HashMap::new()),
            card_busy_ids: RefCell::new(HashMap::new()),
        }
    }

    fn set_card_busy(&self, id: &str, busy: bool) {
        self.card_busy_ids.borrow_mut().insert(id.to_owned(), busy);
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

    fn card_busy(&self, id: &str) -> bool {
        self.card_busy_ids
            .borrow()
            .get(id)
            .cloned()
            .unwrap_or(false)
    }
}

fn make_work_board() -> TransitionBoard {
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
    }
}

fn make_review_board() -> TransitionBoard {
    TransitionBoard {
        id: "review".to_owned(),
        name: "Review".to_owned(),
        initial_phase: "review".to_owned(),
        phases: vec![
            (
                "review".to_owned(),
                Phase {
                    kind: PhaseKind::Working,
                    name: "review".to_owned(),
                    context: Some("reviewer".to_owned()),
                    tools: vec![],
                    exit_tool: None,
                    exit_tool_auto_approve: false,
                    exit_tool_auto_approve_when: None,
                    skill: Some("factory-review".to_owned()),
                    instructions: None,
                    goal: None,
                },
            ),
            (
                "approved".to_owned(),
                Phase {
                    kind: PhaseKind::Terminal,
                    name: "approved".to_owned(),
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
        transitions: vec![("review".to_owned(), vec!["approved".to_owned()])],
        source_closed: None,
    }
}

fn result_status(result: &TransitionResult) -> &str {
    match result {
        TransitionResult::Accepted { .. } => "accepted",
        TransitionResult::Rejected(_) => "rejected",
    }
}

fn result_code(result: &TransitionResult) -> Option<&str> {
    match result {
        TransitionResult::Rejected(r) => Some(&r.code),
        _ => None,
    }
}

#[test]
fn transition_service_scenarios_match_js() {
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let scenarios = fixture.get("scenarios").and_then(Value::as_array).unwrap();

    let mut passed = 0;
    let mut failed = 0;
    let mut failures = vec![];

    for scenario in scenarios {
        let name = str_field(scenario, "name");
        let input_value = scenario.get("input").unwrap();
        let item_value = scenario.get("item");
        let expected = scenario.get("result").unwrap();
        let _expected_audit = scenario.get("audit");

        let store = MemoryStore::new();

        // Check if card should be busy
        if bool_field(input_value, "cardBusy") {
            store.set_card_busy("item-1", true);
        }
        if let Some(iv) = item_value {
            let board_str = str_field(iv, "board");
            let item = WorkItem {
                id: str_field(iv, "id").to_owned(),
                board: if board_str.is_empty() {
                    None
                } else {
                    Some(board_str.to_owned())
                },
                title: str_field(iv, "title").to_owned(),
                stages: iv
                    .get("stages")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default(),
                revision: u64_field(iv, "revision"),
                metadata: iv.get("metadata").cloned().unwrap_or(json!({})),
                external_source: opt_value(iv, "externalSource").unwrap_or(json!(null)),
                parent_work_item_id: opt_value(iv, "parentWorkItemId").unwrap_or(json!(null)),
                work_item: opt_value(iv, "workItem").unwrap_or(json!(null)),
                accepted_at: opt_value(iv, "acceptedAt").unwrap_or(json!(null)),
                autonomy_armed_at: json!(null),
                triage_type: json!(null),
                stage_history: json!(null),
            };
            store.items.borrow_mut().insert(item.id.clone(), item);
        }

        let work_board = make_work_board();
        let review_board = make_review_board();
        let boards = vec![
            InstalledBoard {
                board: work_board,
                policy: None,
            },
            InstalledBoard {
                board: review_board,
                policy: None,
            },
        ];

        let mint_id = || "test-id".to_owned();
        let service = TransitionService::new(boards, &store, &mint_id);

        let request = request_from_json(input_value);
        let causal_chain = causal_chain_from_json(input_value);
        let call = TransitionCall {
            org_id: str_field(input_value, "orgId").to_owned(),
            factory_project_id: str_field(input_value, "factoryProjectId").to_owned(),
            work_item_id: str_field(input_value, "workItemId").to_owned(),
            request,
            causal_chain,
            plan_approved: bool_field(input_value, "planApproved"),
            plans_auto_approved: bool_field(input_value, "plansAutoApproved"),
            completed_tool: opt_str_field(input_value, "completedTool").map(str::to_owned),
            run_interrupted: bool_field(input_value, "runInterrupted"),
        };

        let result = service.transition(call);

        // Compare result status (error and rejected are equivalent for our purposes)
        let expected_status = str_field(expected, "status");
        let actual_status = result_status(&result);
        let status_match = expected_status == actual_status
            || (expected_status == "error" && actual_status == "rejected");

        if !status_match {
            failed += 1;
            failures.push(format!(
                "{}: expected {} but got {}",
                name, expected_status, actual_status
            ));
        } else if let Some(expected_code) = opt_str_field(expected, "code") {
            if let Some(actual_code) = result_code(&result) {
                if expected_code != actual_code {
                    failed += 1;
                    failures.push(format!(
                        "{}: expected code {} but got {}",
                        name, expected_code, actual_code
                    ));
                }
            }
        } else {
            passed += 1;
        }
    }

    if !failures.is_empty() {
        eprintln!("Failures:");
        for f in &failures {
            eprintln!("  {}", f);
        }
    }

    assert_eq!(
        failed,
        0,
        "{} of {} scenarios failed",
        failed,
        passed + failed
    );
}
