//! Replays extended transition service scenarios (auto-approval, PR rejection, audit)
//! captured from the original JS FactoryTransitionService.

#![allow(clippy::unwrap_used)]
#![allow(clippy::collapsible_if)]

use std::cell::RefCell;
use std::collections::HashMap;

use factory_board_workflow::transition::actor::TransitionActor;
use factory_board_workflow::transition::board::{Phase, PhaseKind, TransitionBoard};
use factory_board_workflow::transition::request::{Ingress, TransitionRequest};
use factory_board_workflow::transition::service::{InstalledBoard, TransitionCall, TransitionService};
use factory_board_workflow::transition::store::{CommitInput, TransitionResult, TransitionStore, WorkItem};
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("fixtures/transition_service_extended.json");

fn str_field<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

fn test_board() -> TransitionBoard {
    TransitionBoard {
        id: "work".to_owned(),
        name: "Work".to_owned(),
        initial_phase: "intake".to_owned(),
        phases: vec![
            ("intake".to_owned(), Phase {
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
            }),
            ("planning".to_owned(), Phase {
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
            }),
            ("execute".to_owned(), Phase {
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
            }),
            ("pr-review".to_owned(), Phase {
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
            }),
            ("done".to_owned(), Phase {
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
            }),
            ("canceled".to_owned(), Phase {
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
            }),
        ],
        transitions: vec![
            ("intake".to_owned(), vec!["planning".to_owned(), "pr-review".to_owned(), "done".to_owned(), "canceled".to_owned()]),
            ("planning".to_owned(), vec!["execute".to_owned(), "intake".to_owned(), "done".to_owned(), "canceled".to_owned()]),
            ("execute".to_owned(), vec!["pr-review".to_owned(), "planning".to_owned(), "done".to_owned(), "canceled".to_owned()]),
            ("pr-review".to_owned(), vec!["execute".to_owned(), "intake".to_owned(), "done".to_owned(), "canceled".to_owned()]),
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
    fn get(&self, id: &str) -> Option<WorkItem> {
        self.items.borrow().get(id).cloned()
    }

    fn commit(&self, input: CommitInput) -> Option<TransitionResult> {
        let mut items = self.items.borrow_mut();
        let item = items.get(&input.work_item_id).cloned();
        if let Some(mut item) = item {
            if input.expected_revision != item.revision {
                return Some(TransitionResult::Rejected(Rejection {
                    transition_id: "t1".to_owned(),
                    item_id: input.work_item_id.clone(),
                    code: "stale".to_owned(),
                    reason: "stale".to_owned(),
                }));
            }
            item.stages = vec![input.destination_stage.clone()];
            item.revision += 1;
            items.insert(input.work_item_id.clone(), item);
        }
        None
    }

    fn result_by_ingress(&self, _identity: &str) -> Option<TransitionResult> {
        None
    }

    fn card_busy(&self, _id: &str) -> bool {
        false
    }
}

use factory_board_workflow::transition::rejection::Rejection;

#[test]
fn extended_transition_scenarios_match_js() {
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap();
    let scenarios = fixture.get("scenarios").and_then(Value::as_array).unwrap();

    let store = MemoryStore::new();
    let board = test_board();
    let boards = vec![InstalledBoard {
        board,
        policy: None,
    }];
    let mint_id = || "test-id".to_owned();
    let service = TransitionService::new(boards, &store, &mint_id);

    for (i, scenario) in scenarios.iter().enumerate() {
        let name = str_field(scenario, "name");
        let result_value = scenario.get("result").unwrap();
        let expected_status = str_field(result_value, "status");
        let expected_stage = str_field(result_value, "stage");
        let work_item_id = format!("w{}", i + 1);

        let (from_stage, to_stage, actor, completed_tool, plan_approved) = match name {
            "auto_approve_planning_to_execute" => {
                ("planning", "execute", TransitionActor::Agent { binding_id: "undefined".to_owned(), role: "".to_owned() }, None, false)
            }
            "non_auto_approve_execute_to_pr_review_requires_completed_tool" => {
                ("execute", "pr-review", TransitionActor::Agent { binding_id: "undefined".to_owned(), role: "".to_owned() }, None, false)
            }
            "non_auto_approve_execute_to_pr_review_succeeds_with_completed_tool" => {
                ("execute", "pr-review", TransitionActor::Agent { binding_id: "undefined".to_owned(), role: "".to_owned() }, Some("submit_build".to_owned()), false)
            }
            "human_can_move_past_exit_tool" => {
                ("execute", "pr-review", TransitionActor::Human { id: "h1".to_owned() }, None, false)
            }
            "plan_approved_flag_allows_non_auto_approve" => {
                ("planning", "execute", TransitionActor::Agent { binding_id: "undefined".to_owned(), role: "".to_owned() }, Some("submit_plan".to_owned()), true)
            }
            "audit_recorded_accepted" => {
                ("intake", "planning", TransitionActor::Human { id: "h1".to_owned() }, None, false)
            }
            "audit_recorded_rejected" => {
                ("planning", "planning", TransitionActor::Human { id: "h1".to_owned() }, None, false)
            }
            _ => ("intake", "planning", TransitionActor::Human { id: "h1".to_owned() }, None, false),
        };

        let item = WorkItem {
            id: work_item_id.clone(),
            board: Some("work".to_owned()),
            title: "item".to_owned(),
            stages: vec![from_stage.to_owned()],
            revision: 1,
            metadata: json!({}),
            external_source: json!(null),
            parent_work_item_id: json!(null),
            work_item: json!(null),
            accepted_at: json!(null),
            autonomy_armed_at: json!(null),
            triage_type: json!(null),
            stage_history: json!(null),
        };
        store.items.borrow_mut().insert(work_item_id.clone(), item);

        let ingress = Ingress {
            identity: match &actor {
                TransitionActor::Human { id } => id.to_owned(),
                TransitionActor::Agent { binding_id, .. } => format!("agent:{binding_id}"),
                _ => "system".to_owned(),
            },
            transition_id: None,
            kind: match &actor {
                TransitionActor::Human { .. } => "human".to_owned(),
                TransitionActor::Agent { .. } => "agent".to_owned(),
                _ => "system".to_owned(),
            },
        };

        let request = TransitionRequest {
            board: "work".to_owned(),
            stage: to_stage.to_owned(),
            expected_revision: 1,
            actor: actor.clone(),
            ingress,
            cause: None,
            event_route: false,
            initial_entry: false,
            reenter: false,
            to_board: None,
        };

        let call = TransitionCall {
            org_id: "org".to_owned(),
            factory_project_id: "proj".to_owned(),
            work_item_id: work_item_id.clone(),
            request,
            causal_chain: vec![],
            plan_approved,
            plans_auto_approved: false,
            completed_tool,
            run_interrupted: false,
        };

        let result = service.transition(call);
        let actual_status = match &result {
            TransitionResult::Accepted { .. } => "accepted",
            TransitionResult::Rejected(_) => "rejected",
        };

        assert_eq!(
            expected_status, actual_status,
            "Scenario '{}' expected {} but got {}",
            name, expected_status, actual_status
        );

        if expected_status == "accepted" {
            if let Some(item) = store.get(&work_item_id) {
                if let Some(current_stage) = item.stages.last() {
                    assert_eq!(
                        expected_stage, current_stage,
                        "Scenario '{}' expected stage '{}' but got '{}'",
                        name, expected_stage, current_stage
                    );
                }
            }
        }
    }
}