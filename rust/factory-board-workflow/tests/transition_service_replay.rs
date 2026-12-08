//! Replays transition service scenarios captured from the original JS FactoryTransitionService.
//! Each scenario holds full inputs (board def, card, policy ctx, fake returns) and expected
//! results (result, journal, audit entries). The Rust replay deserializes inputs from the
//! fixture and asserts result + journal + audit equal.

use std::cell::RefCell;
use std::collections::HashMap;

use factory_board_workflow::transition::actor::TransitionActor;
use factory_board_workflow::transition::audit::{AuditEntry, AuditRecorder, AuditTarget};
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

/// Records audit entries for comparison.
struct RecordingAudit {
    entries: RefCell<Vec<AuditEntry>>,
}

impl RecordingAudit {
    fn new() -> Self {
        RecordingAudit {
            entries: RefCell::new(vec![]),
        }
    }

    fn entries(&self) -> Vec<AuditEntry> {
        self.entries.borrow().clone()
    }
}

impl AuditRecorder for RecordingAudit {
    fn record(&self, entry: AuditEntry) {
        self.entries.borrow_mut().push(entry);
    }
}

/// Store that records calls for comparison.
struct MemoryStore {
    items: RefCell<HashMap<String, WorkItem>>,
    result_by_ingress: RefCell<HashMap<String, TransitionResult>>,
    card_busy_ids: RefCell<HashMap<String, bool>>,
    calls: RefCell<Vec<StoreCall>>,
}

#[derive(Debug, Clone, Copy)]
enum StoreCall {
    Get,
    Commit,
    ListDeferredDecisions,
    ResultByIngress,
}

impl MemoryStore {
    fn new() -> Self {
        MemoryStore {
            items: RefCell::new(HashMap::new()),
            result_by_ingress: RefCell::new(HashMap::new()),
            card_busy_ids: RefCell::new(HashMap::new()),
            calls: RefCell::new(vec![]),
        }
    }

    fn set_card_busy(&self, id: &str, busy: bool) {
        self.card_busy_ids.borrow_mut().insert(id.to_owned(), busy);
    }

    fn calls(&self) -> Vec<StoreCall> {
        self.calls.borrow().clone()
    }
}

impl TransitionStore for MemoryStore {
    fn get(&self, _org_id: &str, id: &str) -> Option<WorkItem> {
        self.calls.borrow_mut().push(StoreCall::Get);
        self.items.borrow().get(id).cloned()
    }

    fn commit(&self, input: CommitInput) -> Option<TransitionResult> {
        self.calls.borrow_mut().push(StoreCall::Commit);
        let mut items = self.items.borrow_mut();
        let item = items.get(&input.work_item_id).cloned();
        if let Some(mut item) = item {
            if input.expected_revision != item.revision {
                return Some(TransitionResult::Rejected(Rejection {
                    transition_id: input.transition_id.clone(),
                    item_id: input.work_item_id.clone(),
                    code: "stale".to_owned(),
                    reason: factory_board_workflow::transition::rejection::REVISION_CONFLICT_REASON
                        .to_owned(),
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
            items.insert(input.work_item_id.clone(), item);
            Some(TransitionResult::Accepted {
                transition_id: input.transition_id,
                item_id: input.work_item_id,
                stage: input.destination_stage,
                revision: input.expected_revision + 1,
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

    fn result_by_ingress(
        &self,
        _org_id: &str,
        _project_id: &str,
        identity: &str,
    ) -> Option<TransitionResult> {
        self.calls.borrow_mut().push(StoreCall::ResultByIngress);
        self.result_by_ingress.borrow().get(identity).cloned()
    }

    fn card_busy(&self, query: &BusyQuery<'_>) -> bool {
        self.calls
            .borrow_mut()
            .push(StoreCall::ListDeferredDecisions);
        self.card_busy_ids
            .borrow()
            .get(query.work_item_id)
            .cloned()
            .unwrap_or(false)
    }
}

/// Construct a TransitionBoard from fixture JSON
fn make_board_from_json(value: &Value) -> TransitionBoard {
    let id = value["id"].as_str().unwrap_or("").to_owned();
    let name = value["name"].as_str().unwrap_or("").to_owned();
    let initial_phase = value["initialPhase"].as_str().unwrap_or("").to_owned();

    let phases: Vec<(String, Phase)> = value["phases"]
        .as_object()
        .map(|obj| {
            obj.iter()
                .map(|(key, phase_val)| {
                    let kind = match phase_val["kind"].as_str().unwrap_or("") {
                        "resting" => PhaseKind::Resting,
                        "working" => PhaseKind::Working,
                        "terminal" => PhaseKind::Terminal,
                        _ => PhaseKind::Working,
                    };
                    let name = phase_val["name"].as_str().unwrap_or("").to_owned();
                    let context = phase_val["runner"]["context"].as_str().map(str::to_owned);
                    let tools: Vec<String> = phase_val["tools"]
                        .as_array()
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|v| v.as_str())
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                    let exit_tool = phase_val["exitTool"]
                        .as_object()
                        .map(|obj| obj["id"].as_str().unwrap_or("").to_owned())
                        .or_else(|| phase_val["exitTool"].as_str().map(str::to_owned));
                    let skill = phase_val["runner"]["skill"].as_str().map(str::to_owned);
                    (
                        key.to_owned(),
                        Phase {
                            kind,
                            name,
                            context,
                            tools,
                            exit_tool,
                            exit_tool_auto_approve: false,
                            exit_tool_auto_approve_when: None,
                            skill,
                            instructions: None,
                            goal: None,
                        },
                    )
                })
                .collect()
        })
        .unwrap_or_default();

    let transitions: Vec<(String, Vec<String>)> = value["transitions"]
        .as_object()
        .map(|obj| {
            obj.iter()
                .filter_map(|(key, trans_val)| {
                    let targets: Vec<String> = trans_val
                        .as_array()?
                        .iter()
                        .filter_map(|v| v.as_str())
                        .map(str::to_owned)
                        .collect();
                    Some((key.to_owned(), targets))
                })
                .collect()
        })
        .unwrap_or_default();

    TransitionBoard {
        id,
        name,
        initial_phase,
        phases,
        transitions,
        source_closed: None,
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
                    name: "Intake".to_owned(),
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
                    name: "Planning".to_owned(),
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
                    name: "Building".to_owned(),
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
                    kind: PhaseKind::Working,
                    name: "Pr-review".to_owned(),
                    context: Some("review".to_owned()),
                    tools: vec!["factory_review_source".to_owned()],
                    exit_tool: Some("factory_record_review_verdict".to_owned()),
                    exit_tool_auto_approve: false,
                    exit_tool_auto_approve_when: None,
                    skill: Some("factory-review".to_owned()),
                    instructions: None,
                    goal: None,
                },
            ),
            (
                "done".to_owned(),
                Phase {
                    kind: PhaseKind::Terminal,
                    name: "Done".to_owned(),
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
                    name: "Canceled".to_owned(),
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
            ("done".to_owned(), vec!["pr-review".to_owned()]),
        ],
        source_closed: None,
    }
}

fn make_review_board() -> TransitionBoard {
    TransitionBoard {
        id: "review".to_owned(),
        name: "Review".to_owned(),
        initial_phase: "intake".to_owned(),
        phases: vec![
            (
                "intake".to_owned(),
                Phase {
                    kind: PhaseKind::Resting,
                    name: "Intake".to_owned(),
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
                "review".to_owned(),
                Phase {
                    kind: PhaseKind::Working,
                    name: "Reviewing".to_owned(),
                    context: Some("review".to_owned()),
                    tools: vec![
                        "factory_record_review_verdict".to_owned(),
                        "factory_review_source".to_owned(),
                    ],
                    exit_tool: None,
                    exit_tool_auto_approve: false,
                    exit_tool_auto_approve_when: None,
                    skill: Some("factory-review".to_owned()),
                    instructions: None,
                    goal: None,
                },
            ),
            (
                "done".to_owned(),
                Phase {
                    kind: PhaseKind::Terminal,
                    name: "Done".to_owned(),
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
                    name: "Canceled".to_owned(),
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
                    "review".to_owned(),
                    "done".to_owned(),
                    "canceled".to_owned(),
                ],
            ),
            (
                "review".to_owned(),
                vec![
                    "intake".to_owned(),
                    "done".to_owned(),
                    "canceled".to_owned(),
                ],
            ),
            ("done".to_owned(), vec!["review".to_owned()]),
            ("canceled".to_owned(), vec!["review".to_owned()]),
        ],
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

fn result_reason(result: &TransitionResult) -> Option<&str> {
    match result {
        TransitionResult::Rejected(r) => Some(&r.reason),
        _ => None,
    }
}

/// Compares a whole audit entry against the JS audit record: every field, every target, all metadata.
fn audit_entry_matches(actual: &AuditEntry, expected: &Value) -> bool {
    let scalars_match = actual.org_id == str_field(expected, "orgId")
        && actual.factory_project_id == str_field(expected, "factoryProjectId")
        && actual.actor_id == str_field(expected, "actorId")
        && actual.actor_type == str_field(expected, "actorType")
        && actual.action == str_field(expected, "action");
    scalars_match
        && targets_match(&actual.targets, expected)
        && metadata_matches(&actual.metadata, expected.get("metadata"))
}

fn targets_match(actual: &[AuditTarget], expected: &Value) -> bool {
    let Some(expected_targets) = expected.get("targets").and_then(Value::as_array) else {
        return false;
    };
    actual.len() == expected_targets.len()
        && actual
            .iter()
            .zip(expected_targets)
            .all(|(a, e)| a.r#type == str_field(e, "type") && a.id == str_field(e, "id"))
}

/// JS metadata: `null` values are absent in Rust; numbers compare numerically.
/// `transitionId` is excluded: it is a per-transition UUID the fixture does not pin.
fn metadata_matches(actual: &HashMap<String, String>, expected: Option<&Value>) -> bool {
    let actual: HashMap<&String, &String> = actual
        .iter()
        .filter(|(k, _)| k.as_str() != "transitionId")
        .collect();
    let Some(expected) = expected.and_then(Value::as_object) else {
        return actual.is_empty();
    };
    let expected_present = expected.values().filter(|v| !v.is_null()).count();
    if expected_present != actual.len() {
        return false;
    }
    expected.iter().all(|(k, v)| match v {
        Value::Null => !actual.contains_key(k),
        Value::String(s) => actual.get(k).map(|a| a.as_str()) == Some(s.as_str()),
        other => actual.get(k).map(|a| a.as_str()) == Some(other.to_string().as_str()),
    })
}

#[test]
fn transition_service_scenarios_match_js() -> Result<(), String> {
    let fixture: Value = serde_json::from_str(FIXTURE).map_err(|e| e.to_string())?;
    let scenarios = fixture
        .get("scenarios")
        .and_then(Value::as_array)
        .ok_or("fixture has no scenarios")?;

    let mut passed = 0;
    let mut failed = 0;
    let mut failures = vec![];

    for scenario in scenarios {
        let name = str_field(scenario, "name");
        let input_value = scenario.get("input").ok_or("scenario has no input")?;
        let item_value = scenario.get("item");
        let expected = scenario.get("result").ok_or("scenario has no result")?;
        let expected_audit = scenario.get("audit");
        let expected_journal = scenario.get("journal");

        let store = MemoryStore::new();
        let audit = RecordingAudit::new();

        if bool_field(input_value, "cardBusy") {
            store.set_card_busy("item-1", true);
        }
        // Set up replay result if the scenario expects it
        let replay_result = input_value.get("replayResult");
        if let Some(rr) = replay_result {
            let rr_val: Value = serde_json::from_value(rr.clone()).map_err(|e| e.to_string())?;
            let rr_transition_id = str_field(&rr_val, "transitionId");
            let rr_stage = str_field(&rr_val, "stage");
            let rr_revision = u64_field(&rr_val, "revision");
            let rr_result = TransitionResult::Accepted {
                transition_id: rr_transition_id.to_owned(),
                item_id: str_field(input_value, "workItemId").to_owned(),
                stage: rr_stage.to_owned(),
                revision: rr_revision,
                decisions: vec![],
            };
            let ingress = input_value.get("ingress").ok_or("replay has no ingress")?;
            let ingress_identity = str_field(ingress, "identity");
            store
                .result_by_ingress
                .borrow_mut()
                .insert(ingress_identity.to_owned(), rr_result);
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

        // Load board definitions from fixture
        let fixture: Value = serde_json::from_str(FIXTURE).map_err(|e| e.to_string())?;
        let boards_from_fixture = fixture.get("boards").and_then(Value::as_array);
        let boards = if let Some(boards_val) = boards_from_fixture {
            boards_val
                .iter()
                .map(|b| {
                    let board = make_board_from_json(b);
                    InstalledBoard {
                        board,
                        policy: None,
                    }
                })
                .collect()
        } else {
            vec![
                InstalledBoard {
                    board: make_work_board(),
                    policy: None,
                },
                InstalledBoard {
                    board: make_review_board(),
                    policy: None,
                },
            ]
        };

        let mint_id = || "test-id".to_owned();
        let mut service = TransitionService::new(boards, &store, &mint_id);
        service.with_audit(&audit);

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
            route_filing: bool_field(input_value, "routeFiling"),
            untrusted_pull_request_event: bool_field(input_value, "untrustedPullRequestEvent"),
        };

        let result = service.transition(call);

        // Strict: status must equal the JS result status; no per-scenario exemptions.
        let expected_status = str_field(expected, "status");
        let actual_status = result_status(&result);
        let mut scenario_failed = false;
        let mut scenario_reasons = vec![];

        if expected_status != actual_status {
            scenario_failed = true;
            scenario_reasons.push(format!(
                "status: expected {} but got {}",
                expected_status, actual_status
            ));
        }

        // Check result code (only for non-accepted)
        if expected_status != "accepted"
            && let Some(expected_code) = opt_str_field(expected, "code")
        {
            if let Some(actual_code) = result_code(&result) {
                if expected_code != actual_code {
                    scenario_failed = true;
                    scenario_reasons.push(format!(
                        "code: expected {} but got {}",
                        expected_code, actual_code
                    ));
                }
            } else {
                scenario_failed = true;
                scenario_reasons.push(format!("code: expected {} but got none", expected_code));
            }
        }

        // Strict: the reason must equal the JS reason exactly.
        if let Some(expected_reason) = opt_str_field(expected, "reason") {
            let actual_reason = result_reason(&result).unwrap_or_default();
            if actual_reason != expected_reason {
                scenario_failed = true;
                scenario_reasons.push(format!(
                    "reason: expected {} but got {}",
                    expected_reason, actual_reason
                ));
            }
        }

        // Check audit entries
        if let Some(expected_audit_arr) = expected_audit.and_then(Value::as_array) {
            let actual_entries = audit.entries();
            if actual_entries.len() != expected_audit_arr.len() {
                scenario_failed = true;
                scenario_reasons.push(format!(
                    "audit count: expected {} but got {}",
                    expected_audit_arr.len(),
                    actual_entries.len()
                ));
            } else {
                for (i, exp_entry) in expected_audit_arr.iter().enumerate() {
                    if !audit_entry_matches(&actual_entries[i], exp_entry) {
                        scenario_failed = true;
                        scenario_reasons
                            .push(format!("audit[{}]: entry mismatch (name={})", i, name));
                        break;
                    }
                }
            }
        }

        // Check store call sequence (types only, order matters)
        let actual_calls = store.calls();
        if let Some(expected_obj) = expected_journal.and_then(Value::as_object)
            && let Some(exp_calls) = expected_obj.get("calls").and_then(Value::as_array)
        {
            if actual_calls.len() != exp_calls.len() {
                scenario_failed = true;
                scenario_reasons.push(format!(
                    "call count: expected {} but got {}",
                    exp_calls.len(),
                    actual_calls.len()
                ));
            } else {
                for (i, exp_call) in exp_calls.iter().enumerate() {
                    let expected_type = str_field(exp_call, "type");
                    let actual_type = match &actual_calls[i] {
                        StoreCall::Get => "get",
                        StoreCall::Commit => "commit",
                        StoreCall::ListDeferredDecisions => "list_deferred_decisions",
                        StoreCall::ResultByIngress => "result_by_ingress",
                    };
                    if actual_type != expected_type {
                        scenario_failed = true;
                        scenario_reasons.push(format!(
                            "call[{}]: expected {} but got {} (name={})",
                            i, expected_type, actual_type, name
                        ));
                        break;
                    }
                }
            }
        }

        if scenario_failed {
            failed += 1;
            failures.push(format!("{}: {}", name, scenario_reasons.join("; ")));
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
    Ok(())
}
