//! Replays transition service scenarios captured from the original JS FactoryTransitionService.
//! Each scenario holds full inputs (board def, card, policy ctx, fake returns) and expected
//! results (result, journal, audit entries). The Rust replay deserializes inputs from the
//! fixture and asserts result + journal + audit equal.

use std::cell::RefCell;
use std::collections::HashMap;

use factory_board_workflow::transition::actor::TransitionActor;
use factory_board_workflow::transition::audit::{AuditEntry, AuditRecorder, AuditTarget};
use factory_board_workflow::transition::board::{Phase, PhaseKind, TransitionBoard};
use factory_board_workflow::transition::evaluation::Evaluation;
use factory_board_workflow::transition::rejection::Rejection;
use factory_board_workflow::transition::request::{Ingress, TransitionRequest};
use factory_board_workflow::transition::consent::Autonomy;
use factory_board_workflow::transition::service::{
    InstalledBoard, TransitionCall, TransitionError, TransitionService,
};
use factory_board_workflow::transition::store::{
    BusyQuery, CommitInput, CommitOutcome, TransitionResult, TransitionStore, WorkItem,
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

/// Store that records every call as the JS journal shape, so arguments are compared too.
struct MemoryStore {
    items: RefCell<HashMap<String, WorkItem>>,
    result_by_ingress: RefCell<HashMap<String, TransitionResult>>,
    card_busy_ids: RefCell<HashMap<String, bool>>,
    calls: RefCell<Vec<Value>>,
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

    fn calls(&self) -> Vec<Value> {
        self.calls.borrow().clone()
    }
}

/// The `commitTransition` argument as the JS journal records it (flat, optional fields absent).
fn commit_call_json(input: &CommitInput) -> Value {
    let mut call = json!({
        "type": "commit",
        "workItemId": input.work_item_id,
        "expectedRevision": input.expected_revision,
        "destinationStage": input.destination_stage,
        "actorId": input.actor_id,
        "ingressIdentity": input.ingress_identity,
        "transitionId": input.transition_id,
        "causalChain": input.causal_chain,
        "evaluation": input.evaluation.to_json(),
    });
    if let Some(board) = &input.destination_board {
        call["destinationBoard"] = json!(board);
    }
    call["autonomy"] = match input.autonomy {
        Some(Autonomy::Arm) => json!("arm"),
        Some(Autonomy::Disarm) => json!("disarm"),
        None => Value::Null,
    };
    call["consentedBy"] = json!(input.consented_by);
    call
}

impl TransitionStore for MemoryStore {
    fn get(&self, _org_id: &str, id: &str) -> Option<WorkItem> {
        self.calls.borrow_mut().push(json!({ "type": "get", "id": id }));
        self.items.borrow().get(id).cloned()
    }

    fn commit(&self, input: CommitInput) -> CommitOutcome {
        self.calls.borrow_mut().push(commit_call_json(&input));
        let mut items = self.items.borrow_mut();
        let Some(mut item) = items.get(&input.work_item_id).cloned() else {
            return CommitOutcome::Missing;
        };
        if input.expected_revision != item.revision {
            return CommitOutcome::Stale;
        }
        if let Evaluation::Rejected { code, reason } = &input.evaluation {
            return CommitOutcome::Committed(TransitionResult::Rejected(Rejection {
                transition_id: input.transition_id.clone(),
                item_id: input.work_item_id.clone(),
                code: code.clone(),
                reason: reason.clone(),
            }));
        }
        item.revision = input.expected_revision + 1;
        items.insert(input.work_item_id.clone(), item);
        CommitOutcome::Committed(TransitionResult::Accepted {
            transition_id: input.transition_id,
            item_id: input.work_item_id,
            stage: input.destination_stage,
            revision: input.expected_revision + 1,
            decisions: vec![],
        })
    }

    fn result_by_ingress(
        &self,
        _org_id: &str,
        _project_id: &str,
        identity: &str,
    ) -> Option<TransitionResult> {
        self.calls
            .borrow_mut()
            .push(json!({ "type": "result_by_ingress", "identity": identity }));
        self.result_by_ingress.borrow().get(identity).cloned()
    }

    fn card_busy(&self, query: &BusyQuery<'_>) -> bool {
        self.calls
            .borrow_mut()
            .push(json!({ "type": "list_deferred_decisions", "workItemId": query.work_item_id }));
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

/// Scenario count the captured JS fixture holds; a shorter or longer fixture is a failure.
const EXPECTED_SCENARIOS: usize = 69;

/// Placeholder both sides use for a UUID. The JS capture mints a random transition id per call and
/// Rust mints its own, so a UUID is compared by shape, never by value.
const UUID_PLACEHOLDER: &str = "<uuid>";

fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

fn normalize_uuids(value: &Value) -> Value {
    match value {
        Value::String(s) if is_uuid(s) => json!(UUID_PLACEHOLDER),
        Value::Array(items) => Value::Array(items.iter().map(normalize_uuids).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), normalize_uuids(v)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// The JSON pointer of the first place `actual` and `expected` differ, or `None` when equal.
fn first_diff(pointer: &str, actual: &Value, expected: &Value) -> Option<String> {
    match (actual, expected) {
        (Value::Object(a), Value::Object(e)) => {
            let keys: std::collections::BTreeSet<&String> = a.keys().chain(e.keys()).collect();
            keys.into_iter().find_map(|k| match (a.get(k), e.get(k)) {
                (Some(x), Some(y)) => first_diff(&format!("{pointer}/{k}"), x, y),
                _ => Some(format!("{pointer}/{k}: present on one side only")),
            })
        }
        (Value::Array(a), Value::Array(e)) if a.len() == e.len() => a
            .iter()
            .zip(e)
            .enumerate()
            .find_map(|(i, (x, y))| first_diff(&format!("{pointer}/{i}"), x, y)),
        (Value::Array(a), Value::Array(e)) => {
            Some(format!("{pointer}: length {} vs {}", a.len(), e.len()))
        }
        _ if actual == expected => None,
        _ => Some(format!("{pointer}: actual {actual} vs expected {expected}")),
    }
}

/// The result as the JS service returns it: a rejection or acceptance, or the thrown error.
fn result_json(result: &Result<TransitionResult, TransitionError>) -> Value {
    match result {
        Err(e) => json!({
            "status": "error",
            "name": e.name,
            "message": e.message,
        }),
        Ok(TransitionResult::Accepted { stage, revision, .. }) => json!({
            "status": "accepted",
            "stage": stage,
            "revision": revision,
        }),
        Ok(TransitionResult::Rejected(r)) => json!({
            "status": "rejected",
            "code": r.code,
            "reason": r.reason,
        }),
    }
}

fn target_json(target: &AuditTarget) -> Value {
    let mut out = json!({ "type": target.r#type, "id": target.id });
    if let Some(name) = &target.name {
        out["name"] = json!(name);
    }
    out
}

/// A whole audit entry in the JS record's shape: every field the entry carries.
fn audit_entry_json(entry: &AuditEntry) -> Value {
    let mut out = json!({
        "orgId": entry.org_id,
        "factoryProjectId": entry.factory_project_id,
        "actorId": entry.actor_id,
        "actorType": entry.actor_type,
        "action": entry.action,
        "targets": entry.targets.iter().map(target_json).collect::<Vec<_>>(),
        "metadata": entry.metadata,
        "idempotencyKey": entry.idempotency_key,
    });
    if let Some(profile) = &entry.actor_profile {
        out["actorProfile"] = json!(profile);
    }
    if let Some(context) = &entry.context {
        out["context"] = json!(context);
    }
    out
}

/// The JS audit record as written: compared whole, no field is dropped or coerced.
fn expected_audit_json(expected: &Value) -> Value {
    expected.clone()
}

fn installed_boards(fixture: &Value) -> Vec<InstalledBoard> {
    match fixture.get("boards").and_then(Value::as_array) {
        Some(boards) => boards
            .iter()
            .map(|b| InstalledBoard {
                board: make_board_from_json(b),
                policy: None,
            })
            .collect(),
        None => vec![
            InstalledBoard {
                board: make_work_board(),
                policy: None,
            },
            InstalledBoard {
                board: make_review_board(),
                policy: None,
            },
        ],
    }
}

fn work_item_from_json(iv: &Value) -> WorkItem {
    let board_str = str_field(iv, "board");
    WorkItem {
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
    }
}

/// Seeds the store with the scenario's card-busy flag, replay result, and work item.
fn seed_store(store: &MemoryStore, input: &Value, item: Option<&Value>) -> Result<(), String> {
    if bool_field(input, "cardBusy") {
        store.set_card_busy("item-1", true);
    }
    if let Some(rr) = input.get("replayResult") {
        let replayed = TransitionResult::Accepted {
            transition_id: str_field(rr, "transitionId").to_owned(),
            item_id: str_field(input, "workItemId").to_owned(),
            stage: str_field(rr, "stage").to_owned(),
            revision: u64_field(rr, "revision"),
            decisions: vec![],
        };
        let ingress = input.get("ingress").ok_or("replay has no ingress")?;
        store
            .result_by_ingress
            .borrow_mut()
            .insert(str_field(ingress, "identity").to_owned(), replayed);
    }
    if let Some(iv) = item {
        let work_item = work_item_from_json(iv);
        store
            .items
            .borrow_mut()
            .insert(work_item.id.clone(), work_item);
    }
    Ok(())
}

fn transition_call(input: &Value) -> TransitionCall {
    TransitionCall {
        org_id: str_field(input, "orgId").to_owned(),
        factory_project_id: str_field(input, "factoryProjectId").to_owned(),
        work_item_id: str_field(input, "workItemId").to_owned(),
        request: request_from_json(input),
        causal_chain: causal_chain_from_json(input),
        plan_approved: bool_field(input, "planApproved"),
        plans_auto_approved: bool_field(input, "plansAutoApproved"),
        completed_tool: opt_str_field(input, "completedTool").map(str::to_owned),
        run_interrupted: bool_field(input, "runInterrupted"),
        route_filing: bool_field(input, "routeFiling"),
        untrusted_pull_request_event: bool_field(input, "untrustedPullRequestEvent"),
    }
}

/// Replays one scenario and returns the first JSON pointer where the Rust result, audit, or
/// journal differs from the JS capture, or `None` when all three match exactly.
fn run_scenario(scenario: &Value, fixture: &Value) -> Result<Option<String>, String> {
    let input = scenario.get("input").ok_or("scenario has no input")?;
    let store = MemoryStore::new();
    seed_store(&store, input, scenario.get("item"))?;
    let audit = RecordingAudit::new();
    let mint_id = || "test-id".to_owned();
    let mut service = TransitionService::new(installed_boards(fixture), &store, &mint_id);
    service.with_audit(&audit);
    let result = service.transition(transition_call(input));

    let actual = json!({
        "result": result_json(&result),
        "audit": audit.entries().iter().map(audit_entry_json).collect::<Vec<_>>(),
        "journal": { "calls": store.calls() },
    });
    let expected_audit = scenario
        .get("audit")
        .and_then(Value::as_array)
        .ok_or("scenario has no audit")?;
    let expected = json!({
        "result": scenario.get("result").ok_or("scenario has no result")?,
        "audit": expected_audit.iter().map(expected_audit_json).collect::<Vec<_>>(),
        "journal": scenario.get("journal").ok_or("scenario has no journal")?,
    });
    Ok(first_diff("", &normalize_uuids(&actual), &normalize_uuids(&expected)))
}

#[test]
fn transition_service_scenarios_match_js() -> Result<(), String> {
    let fixture: Value = serde_json::from_str(FIXTURE).map_err(|e| e.to_string())?;
    let scenarios = fixture
        .get("scenarios")
        .and_then(Value::as_array)
        .ok_or("fixture has no scenarios")?;
    if scenarios.len() != EXPECTED_SCENARIOS {
        return Err(format!(
            "fixture has {} scenarios, expected {EXPECTED_SCENARIOS}",
            scenarios.len()
        ));
    }

    let mut failures = vec![];
    for scenario in scenarios {
        let name = str_field(scenario, "name");
        if let Some(diff) = run_scenario(scenario, &fixture)? {
            failures.push(format!("{name}: {diff}"));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} scenarios failed:\n{}",
        failures.len(),
        scenarios.len(),
        failures.join("\n")
    );
    Ok(())
}
