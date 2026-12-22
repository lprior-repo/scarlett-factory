use std::collections::BTreeMap;
use std::io::{self, Write};

use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};

const START_MS: i64 = 1_780_272_000_000;
const DAY_MS: i64 = 86_400_000;
const SWEEP_MS: i64 = 600_000;
const LEASE_MS: i64 = 30_000;
const RUN_CLAIM_LIMIT: usize = 10;
const BOOKKEEPING_CLAIM_LIMIT: usize = 4;
const ORG: &str = "org-1";
const USER: &str = "user-1";
const OWNER_ID: &str = "owner-1";
const WORK_BOARD: &str = "work";
const WORK_INITIAL_PHASE: &str = "intake";
const WORK_PHASES: &[&str] = &["intake", "planning", "review", "done"];
const ZERO_UUID: &str = "00000000-0000-4000-8000-000000000000";

const DRIVE_SCENARIOS: &[&str] = &["lanes-one-each", "expired-lease", "stale-binding"];
const ROUTE_EFFECTS_SCENARIOS: &[&str] = &[
    "transition-applies",
    "transition-message",
    "keep-reconciled",
    "create-linked",
    "resume-routed",
    "resume-routed-disabled",
    "linear-renamed",
    "attach-source-direct",
    "attach-pull-request",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum OracleMode {
    Drive,
    RouteEffects,
}

#[derive(Clone, Debug)]
struct FakeClock {
    now_ms: i64,
}

impl FakeClock {
    fn new() -> Self {
        Self { now_ms: START_MS }
    }

    fn now_ms(&self) -> i64 {
        self.now_ms
    }

    fn advance(&mut self, delta_ms: i64) {
        self.now_ms = self.now_ms.saturating_add(delta_ms);
    }

    fn plain_now(&self) -> Value {
        plain_date(self.now_ms)
    }
}

fn plain_date(ms: i64) -> Value {
    json!({ "$date": format_iso_utc(ms) })
}

fn format_iso_utc(epoch_ms: i64) -> String {
    let secs = epoch_ms.div_euclid(1_000);
    let millis = epoch_ms.rem_euclid(1_000);
    let days = secs.div_euclid(86_400);
    let rem_secs = secs.rem_euclid(86_400);
    let hour = rem_secs / 3_600;
    let minute = (rem_secs % 3_600) / 60;
    let second = rem_secs % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

fn civil_from_days(days_since_unix: i64) -> (i64, i64, i64) {
    let z = days_since_unix + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m, d)
}

fn actor_system() -> Value {
    json!({ "type": "system", "id": "factory-rule-dispatcher" })
}

fn external_source(source_type: &str, source_key: &str) -> Value {
    json!({
        "type": source_type,
        "key": source_key,
    })
}

fn is_run_bearing(decision_type: &str) -> bool {
    matches!(decision_type, "invokeSkill" | "sendMessage")
}

#[derive(Clone, Debug)]
struct WorkItem {
    id: String,
    org_id: String,
    factory_project_id: String,
    title: String,
    board: String,
    stages: Vec<String>,
    revision: i64,
    external_source: Option<Value>,
    attached_sources: Vec<Value>,
    metadata: Map<String, Value>,
}

impl WorkItem {
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "orgId": self.org_id,
            "factoryProjectId": self.factory_project_id,
            "title": self.title,
            "board": self.board,
            "stages": self.stages,
            "revision": self.revision,
            "externalSource": self.external_source,
            "attachedSources": self.attached_sources,
            "metadata": Value::Object(self.metadata.clone()),
        })
    }
}

#[derive(Clone, Debug)]
struct IntakeRoute {
    id: String,
    name: String,
    enabled: bool,
    board_key: String,
    phase_key: String,
}

impl IntakeRoute {
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "enabled": self.enabled,
            "target": {
                "boardKey": self.board_key,
                "phaseKey": self.phase_key,
            }
        })
    }
}

#[derive(Clone, Debug)]
struct DeferredDecision {
    id: String,
    work_item_id: String,
    idempotency_key: String,
    decision_type: String,
    payload: Value,
    status: String,
    lease_owner: Option<String>,
    lease_expires_at_ms: Option<i64>,
    last_error: Option<String>,
}

#[derive(Clone, Debug)]
struct PendingRunStart {
    kickoff_key: String,
    session_id: String,
    created_at_ms: i64,
    status: String,
}

#[derive(Clone, Debug)]
struct CallRecord {
    op: String,
    args: Value,
    result: Option<Value>,
    error: Option<String>,
}

impl CallRecord {
    fn to_event(&self, scenario: &str) -> Value {
        let mut obj = Map::new();
        obj.insert("scenario".to_owned(), Value::String(scenario.to_owned()));
        obj.insert("op".to_owned(), Value::String(self.op.clone()));
        obj.insert("args".to_owned(), self.args.clone());
        if let Some(result) = &self.result {
            obj.insert("result".to_owned(), result.clone());
        }
        if let Some(error) = &self.error {
            obj.insert("error".to_owned(), Value::String(error.clone()));
        }
        Value::Object(obj)
    }
}

#[derive(Clone, Debug)]
struct SummaryCapture {
    scenario: String,
    committed: Vec<Value>,
    claims: Vec<Value>,
    settlements: Vec<Value>,
    pending_start_kickoff_key: Option<String>,
    pending_start_completed: Option<String>,
}

impl SummaryCapture {
    fn new(scenario: &str) -> Self {
        Self {
            scenario: scenario.to_owned(),
            committed: Vec::new(),
            claims: Vec::new(),
            settlements: Vec::new(),
            pending_start_kickoff_key: None,
            pending_start_completed: None,
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "scenario": self.scenario,
            "committed": self.committed,
            "claims": self.claims,
            "settlements": self.settlements,
            "pendingStartKickoffKey": self.pending_start_kickoff_key,
            "pendingStartCompleted": self.pending_start_completed,
        })
    }
}

struct OracleHarness {
    mode: OracleMode,
    clock: FakeClock,
    project_id: String,
    next_item_seq: usize,
    next_route_seq: usize,
    next_eval_seq: usize,
    next_decision_seq: usize,
    items: BTreeMap<String, WorkItem>,
    routes: BTreeMap<String, IntakeRoute>,
    decisions: Vec<DeferredDecision>,
    pending_starts: Vec<PendingRunStart>,
    audit_entries: Vec<Value>,
    calls: Vec<CallRecord>,
    engine_calls: Vec<CallRecord>,
    summary: SummaryCapture,
}

impl OracleHarness {
    fn new(mode: OracleMode, scenario: &str) -> Self {
        Self {
            mode,
            clock: FakeClock::new(),
            project_id: String::new(),
            next_item_seq: 0,
            next_route_seq: 0,
            next_eval_seq: 0,
            next_decision_seq: 0,
            items: BTreeMap::new(),
            routes: BTreeMap::new(),
            decisions: Vec::new(),
            pending_starts: Vec::new(),
            audit_entries: Vec::new(),
            calls: Vec::new(),
            engine_calls: Vec::new(),
            summary: SummaryCapture::new(scenario),
        }
    }

    fn record_ok(&mut self, op: &str, args: Value, result: Value) {
        self.calls.push(CallRecord {
            op: op.to_owned(),
            args,
            result: Some(result),
            error: None,
        });
    }

    fn record_err(&mut self, op: &str, args: Value, error: &str) {
        self.calls.push(CallRecord {
            op: op.to_owned(),
            args,
            result: None,
            error: Some(error.to_owned()),
        });
    }

    fn unmodelled(&mut self, op: &str, args: Value) -> String {
        let message = format!("driver: {op} is not modelled");
        self.calls.push(CallRecord {
            op: op.to_owned(),
            args,
            result: None,
            error: None,
        });
        message
    }

    fn create_project(&mut self, name: &str) -> String {
        let id = "proj-1".to_owned();
        self.project_id = id.clone();
        let result = json!({
            "id": id,
            "orgId": ORG,
            "name": name,
        });
        self.record_ok(
            "projects.create",
            json!([{ "orgId": ORG, "userId": USER, "input": { "name": name } }]),
            result,
        );
        self.project_id.clone()
    }

    fn create_intake_route(
        &mut self,
        name: &str,
        enabled: bool,
        board_key: &str,
        phase_key: &str,
    ) -> IntakeRoute {
        self.next_route_seq += 1;
        let route = IntakeRoute {
            id: format!("route-{}", self.next_route_seq),
            name: name.to_owned(),
            enabled,
            board_key: board_key.to_owned(),
            phase_key: phase_key.to_owned(),
        };
        self.routes.insert(route.id.clone(), route.clone());
        let route_json = route.to_json();
        self.record_ok(
            "boards.createIntakeRoute",
            json!([
                { "orgId": ORG, "factoryProjectId": self.project_id },
                {
                    "name": name,
                    "enabled": enabled,
                    "target": { "boardKey": board_key, "phaseKey": phase_key }
                },
                USER
            ]),
            route_json,
        );
        route
    }

    fn upsert_item(
        &mut self,
        title: &str,
        board: &str,
        stages: Vec<String>,
        ext_source: Option<Value>,
        metadata: Map<String, Value>,
        reuse_mode: Option<&str>,
    ) -> WorkItem {
        if let Some(source) = &ext_source
            && let Some(existing_id) = self.find_item_by_source(source)
            && let Some(existing) = self.items.get_mut(&existing_id)
        {
            if reuse_mode != Some("preserve") {
                existing.title = title.to_owned();
                existing.board = board.to_owned();
                existing.stages = stages.clone();
                existing.revision += 1;
            }
            let snapshot = existing.clone();
            self.record_ok(
                "work-items.upsert",
                json!([{
                    "orgId": ORG,
                    "userId": USER,
                    "factoryProjectId": self.project_id,
                    "input": { "title": title, "board": board, "stages": stages }
                }]),
                json!({ "item": snapshot.to_json(), "created": false }),
            );
            return snapshot;
        }
        self.next_item_seq += 1;
        let id = format!("item-{}", self.next_item_seq);
        let item = WorkItem {
            id: id.clone(),
            org_id: ORG.to_owned(),
            factory_project_id: self.project_id.clone(),
            title: title.to_owned(),
            board: board.to_owned(),
            stages,
            revision: 1,
            external_source: ext_source,
            attached_sources: Vec::new(),
            metadata,
        };
        self.items.insert(id, item.clone());
        self.record_ok(
            "work-items.upsert",
            json!([{
                "orgId": ORG,
                "userId": USER,
                "factoryProjectId": self.project_id,
                "input": { "title": item.title, "board": item.board, "stages": item.stages }
            }]),
            json!({ "item": item.to_json(), "created": true }),
        );
        item
    }

    fn get_item(&mut self, id: &str) -> Option<WorkItem> {
        let found = self.items.get(id).cloned();
        self.record_ok(
            "work-items.get",
            json!([{ "orgId": ORG, "id": id }]),
            found.as_ref().map_or(Value::Null, WorkItem::to_json),
        );
        found
    }

    fn find_item_by_source(&self, source: &Value) -> Option<String> {
        for item in self.items.values() {
            if item.external_source.as_ref() == Some(source) {
                return Some(item.id.clone());
            }
            if item.attached_sources.iter().any(|s| s == source) {
                return Some(item.id.clone());
            }
        }
        None
    }

    fn find_item_by_linear_issue_id(&self, linear_issue_id: &str) -> Option<String> {
        for item in self.items.values() {
            if item.metadata.get("linearIssueId").and_then(Value::as_str) == Some(linear_issue_id) {
                return Some(item.id.clone());
            }
        }
        None
    }

    fn commit_decision(
        &mut self,
        work_item_id: &str,
        expected_revision: i64,
        decision: Value,
        actor: Option<Value>,
    ) -> Result<()> {
        self.next_eval_seq += 1;
        self.next_decision_seq += 1;
        let decision_type = decision
            .get("type")
            .and_then(Value::as_str)
            .context("decision missing type")?
            .to_owned();
        let idempotency_key = decision
            .get("idempotencyKey")
            .and_then(Value::as_str)
            .context("decision missing idempotencyKey")?
            .to_owned();
        let record = DeferredDecision {
            id: format!("dec-{}", self.next_decision_seq),
            work_item_id: work_item_id.to_owned(),
            idempotency_key: idempotency_key.clone(),
            decision_type: decision_type.clone(),
            payload: decision.clone(),
            status: "pending".to_owned(),
            lease_owner: None,
            lease_expires_at_ms: None,
            last_error: None,
        };
        self.decisions.push(record);
        self.summary.committed.push(json!({
            "type": decision_type,
            "idempotencyKey": idempotency_key,
        }));
        let args = json!([{
            "orgId": ORG,
            "factoryProjectId": self.project_id,
            "workItemId": work_item_id,
            "expectedRevision": expected_revision,
            "outcome": { "status": "accepted" },
            "decisions": [decision],
            "ingress": { "identity": format!("ingress-{}", self.next_eval_seq) },
            "now": self.clock.plain_now(),
            "causalChain": [],
            "actor": actor,
            "consentedBy": null
        }]);
        self.record_ok(
            "work-items.commitRuleEvaluation",
            args,
            json!({ "status": "accepted" }),
        );
        Ok(())
    }

    fn claim_deferred_decisions(
        &mut self,
        owner_id: &str,
        limit: usize,
        now_ms: i64,
        lease_expires_at_ms: i64,
        run_bearing_filter: Option<bool>,
    ) -> Vec<DeferredDecision> {
        let mut claimed = Vec::new();
        for decision in &mut self.decisions {
            if claimed.len() >= limit {
                break;
            }
            if let Some(want_run) = run_bearing_filter
                && is_run_bearing(&decision.decision_type) != want_run
            {
                continue;
            }
            let eligible = decision.status == "pending"
                || (decision.status == "claimed"
                    && decision
                        .lease_expires_at_ms
                        .is_some_and(|exp| exp <= now_ms));
            if !eligible {
                continue;
            }
            decision.status = "claimed".to_owned();
            decision.lease_owner = Some(owner_id.to_owned());
            decision.lease_expires_at_ms = Some(lease_expires_at_ms);
            claimed.push(decision.clone());
        }
        let claimed_keys: Vec<String> = claimed.iter().map(|d| d.idempotency_key.clone()).collect();
        self.summary.claims.push(json!({
            "limit": limit,
            "claimed": claimed_keys,
        }));
        self.record_ok(
            "work-items.claimDeferredDecisions",
            json!([{
                "ownerId": owner_id,
                "limit": limit,
                "now": plain_date(now_ms),
                "leaseExpiresAt": plain_date(lease_expires_at_ms)
            }]),
            json!(claimed_keys),
        );
        claimed
    }

    fn complete_deferred_decision(&mut self, decision: &DeferredDecision) {
        if let Some(stored) = self.decisions.iter_mut().find(|d| d.id == decision.id) {
            stored.status = "succeeded".to_owned();
            stored.lease_owner = None;
            stored.lease_expires_at_ms = None;
        }
        self.summary.settlements.push(json!({
            "idempotencyKey": decision.idempotency_key,
            "type": decision.decision_type,
            "operation": "completeDeferredDecision",
            "status": "succeeded"
        }));
        self.record_ok(
            "work-items.completeDeferredDecision",
            json!([{
                "id": decision.id,
                "idempotencyKey": decision.idempotency_key,
                "ownerId": OWNER_ID
            }]),
            json!({ "status": "succeeded" }),
        );
    }

    fn propose_deferred_decision(&mut self, decision: &DeferredDecision) {
        if let Some(stored) = self.decisions.iter_mut().find(|d| d.id == decision.id) {
            stored.status = "proposed".to_owned();
            stored.lease_owner = None;
            stored.lease_expires_at_ms = None;
        }
        self.summary.settlements.push(json!({
            "idempotencyKey": decision.idempotency_key,
            "type": decision.decision_type,
            "operation": "proposeDeferredDecision",
            "status": "proposed"
        }));
        self.record_ok(
            "work-items.proposeDeferredDecision",
            json!([{
                "id": decision.id,
                "idempotencyKey": decision.idempotency_key,
                "ownerId": OWNER_ID
            }]),
            json!({ "status": "proposed" }),
        );
    }

    fn fail_deferred_decision(&mut self, decision: &DeferredDecision, last_error: &str) {
        if let Some(stored) = self.decisions.iter_mut().find(|d| d.id == decision.id) {
            stored.status = "retry".to_owned();
            stored.lease_owner = None;
            stored.lease_expires_at_ms = None;
            stored.last_error = Some(last_error.to_owned());
        }
        self.summary.settlements.push(json!({
            "idempotencyKey": decision.idempotency_key,
            "type": decision.decision_type,
            "operation": "failDeferredDecision",
            "status": "retry",
            "lastError": last_error
        }));
        self.record_ok(
            "work-items.failDeferredDecision",
            json!([{
                "id": decision.id,
                "idempotencyKey": decision.idempotency_key,
                "ownerId": OWNER_ID,
                "lastError": last_error
            }]),
            json!({ "status": "retry" }),
        );
    }

    fn prepare_run_start(
        &mut self,
        work_item_id: &str,
        kickoff_key: &str,
        session_id: &str,
        thread_id: &str,
        branch: &str,
    ) {
        let start = PendingRunStart {
            kickoff_key: kickoff_key.to_owned(),
            session_id: session_id.to_owned(),
            created_at_ms: self.clock.now_ms(),
            status: "pending".to_owned(),
        };
        self.pending_starts.push(start);
        self.summary.pending_start_kickoff_key = Some(kickoff_key.to_owned());
        self.record_ok(
            "work-items.prepareRunStart",
            json!([{
                "orgId": ORG,
                "factoryProjectId": self.project_id,
                "role": "r",
                "kickoffKey": kickoff_key,
                "userId": USER,
                "resourceId": self.project_id,
                "session": { "sessionId": session_id, "threadId": thread_id, "branch": branch },
                "workItem": { "id": work_item_id }
            }]),
            json!({ "kickoffKey": kickoff_key, "status": "pending" }),
        );
    }

    fn attach_source(
        &mut self,
        card_id: &str,
        source: Value,
        expected_revision: Option<i64>,
    ) -> Result<WorkItem, String> {
        let args = json!([{
            "orgId": ORG,
            "id": card_id,
            "source": source,
            "metadata": null,
            "expectedRevision": expected_revision
        }]);
        if !self.items.contains_key(card_id) {
            let msg = format!("work item not found: {card_id}");
            self.record_err("work-items.attachSource", args, &msg);
            return Err(msg);
        }
        if let Some(owner_id) = self.find_item_by_source(&source) {
            if owner_id != card_id {
                let msg = format!("source already owned by work item {owner_id}");
                self.record_err("work-items.attachSource", args, &msg);
                return Err(msg);
            }
            if let Some(existing) = self.items.get(card_id).cloned() {
                self.record_ok("work-items.attachSource", args, existing.to_json());
                return Ok(existing);
            }
        }
        let Some(item) = self.items.get_mut(card_id) else {
            let msg = format!("work item not found: {card_id}");
            self.record_err("work-items.attachSource", args, &msg);
            return Err(msg);
        };
        if let Some(exp) = expected_revision
            && item.revision != exp
        {
            let msg = format!(
                "revision mismatch: expected {exp}, actual {}",
                item.revision
            );
            self.record_err("work-items.attachSource", args, &msg);
            return Err(msg);
        }
        item.attached_sources.push(source);
        item.revision += 1;
        let updated = item.clone();
        self.record_ok("work-items.attachSource", args, updated.to_json());
        Ok(updated)
    }

    fn request_move(
        &mut self,
        card_id: &str,
        board: &str,
        stage: &str,
        reason: &str,
        reenter: bool,
        message: Option<&Value>,
    ) -> Result<WorkItem, String> {
        let req_args = json!([{
            "orgId": ORG,
            "factoryProjectId": self.project_id,
            "workItemId": card_id,
            "board": board,
            "stage": stage,
            "reason": reason,
            "reenter": reenter,
            "message": message
        }]);
        if self.mode == OracleMode::Drive {
            return Err(self.unmodelled("boardEngine.requestMove", req_args));
        }
        if board != WORK_BOARD || !WORK_PHASES.contains(&stage) {
            let msg = format!("unknown board/stage {board}/{stage}");
            self.engine_calls.push(CallRecord {
                op: "boardEngine.requestMove".to_owned(),
                args: req_args,
                result: None,
                error: Some(msg.clone()),
            });
            return Err(msg);
        }
        let Some(item) = self.items.get_mut(card_id) else {
            let msg = format!("work item not found: {card_id}");
            self.engine_calls.push(CallRecord {
                op: "boardEngine.requestMove".to_owned(),
                args: req_args,
                result: None,
                error: Some(msg.clone()),
            });
            return Err(msg);
        };
        item.board = board.to_owned();
        item.stages = vec![stage.to_owned()];
        item.revision += 1;
        let updated = item.clone();
        let audit_entry = json!({
            "orgId": ORG,
            "factoryProjectId": self.project_id,
            "workItemId": updated.id,
            "action": reason,
            "board": board,
            "stage": stage,
            "revision": updated.revision,
            "at": self.clock.plain_now(),
        });
        self.audit_entries.push(audit_entry.clone());
        self.record_ok("audit.append", json!([audit_entry]), json!({ "ok": true }));
        self.engine_calls.push(CallRecord {
            op: "boardEngine.requestMove".to_owned(),
            args: req_args,
            result: Some(json!({ "status": "moved", "item": updated.to_json() })),
            error: None,
        });
        if reenter && let Some(msg_obj) = message {
            let text = msg_obj
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let follow_up = json!({
                "type": "sendMessage",
                "idempotencyKey": format!("transition-msg-{}", updated.revision),
                "role": "r",
                "message": text
            });
            let _ = self.commit_decision(
                &updated.id,
                updated.revision,
                follow_up,
                Some(actor_system()),
            );
        }
        Ok(updated)
    }

    fn execute_upsert_linked(&mut self, decision: &DeferredDecision) -> Result<(), String> {
        let payload = &decision.payload;
        let board = payload
            .get("board")
            .and_then(Value::as_str)
            .unwrap_or(WORK_BOARD);
        let stage = payload
            .get("stage")
            .and_then(Value::as_str)
            .unwrap_or(WORK_INITIAL_PHASE);
        let source_type = payload
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let source_key = payload
            .get("sourceKey")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let title = payload
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("Linked item");
        let src = external_source(source_type, source_key);

        if let Some(attach_target) = payload
            .get("attachTo")
            .and_then(|v| v.get("workItemId"))
            .and_then(Value::as_str)
            && let Some(target_item) = self.items.get(attach_target)
            && target_item.board == WORK_BOARD
        {
            self.attach_source(attach_target, src, None)?;
            return Ok(());
        }

        let linear_id = payload
            .get("metadata")
            .and_then(|m| m.get("linearIssueId"))
            .and_then(Value::as_str);
        let existing_id = self
            .find_item_by_source(&src)
            .or_else(|| linear_id.and_then(|id| self.find_item_by_linear_issue_id(id)));

        if let Some(card_id) = existing_id {
            if let Some(existing) = self.items.get_mut(&card_id)
                && existing.external_source.as_ref() != Some(&src)
            {
                existing.external_source = Some(src.clone());
                existing.revision += 1;
            }
            let route_id = self
                .items
                .get(&card_id)
                .and_then(|item| item.metadata.get("intakeRouteId"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            if let Some(rid) = route_id {
                let target_phase = self
                    .routes
                    .get(&rid)
                    .filter(|r| r.enabled)
                    .map_or_else(|| WORK_INITIAL_PHASE.to_owned(), |r| r.phase_key.clone());
                let current_stage = self
                    .items
                    .get(&card_id)
                    .and_then(|i| i.stages.first())
                    .cloned()
                    .unwrap_or_default();
                if current_stage != target_phase {
                    self.request_move(
                        &card_id,
                        board,
                        &target_phase,
                        "routed_card_resumed",
                        false,
                        None,
                    )?;
                }
                return Ok(());
            }
            let at_initial = self
                .items
                .get(&card_id)
                .is_some_and(|i| i.stages.first().map(String::as_str) == Some(WORK_INITIAL_PHASE));
            if at_initial && stage != WORK_INITIAL_PHASE {
                self.request_move(
                    &card_id,
                    board,
                    stage,
                    "linked_item_reconciled",
                    false,
                    None,
                )?;
            }
            return Ok(());
        }

        let mut metadata = Map::new();
        if let Some(extra_meta) = payload.get("metadata").and_then(Value::as_object) {
            for (k, v) in extra_meta {
                metadata.insert(k.clone(), v.clone());
            }
        }
        metadata.insert(
            "factoryRuleMaterializationKey".to_owned(),
            Value::String(decision.idempotency_key.clone()),
        );
        let created = self.upsert_item(
            title,
            board,
            vec![WORK_INITIAL_PHASE.to_owned()],
            Some(src),
            metadata,
            Some("preserve"),
        );
        self.audit_entries.push(json!({
            "orgId": ORG,
            "factoryProjectId": self.project_id,
            "workItemId": created.id,
            "action": "linked_item_materialized",
            "board": board,
            "stage": WORK_INITIAL_PHASE,
            "at": self.clock.plain_now(),
        }));
        if stage != WORK_INITIAL_PHASE {
            self.request_move(
                &created.id,
                board,
                stage,
                "linked_item_reconciled",
                false,
                None,
            )?;
        }
        Ok(())
    }

    fn run_once(&mut self) {
        let now_ms = self.clock.now_ms();
        let lease_expires_at = now_ms + LEASE_MS;

        let pending_count = self
            .pending_starts
            .iter()
            .filter(|s| s.status == "pending")
            .count();

        self.record_ok("controller.listActiveThreadRuns", json!({}), json!([]));

        let pending_ids: Vec<(usize, String, String, i64)> = self
            .pending_starts
            .iter()
            .enumerate()
            .filter(|(_, s)| s.status == "pending")
            .map(|(i, s)| {
                (
                    i,
                    s.kickoff_key.clone(),
                    s.session_id.clone(),
                    s.created_at_ms,
                )
            })
            .collect();
        for (idx, kickoff_key, session_id, created_at_ms) in pending_ids {
            if now_ms - created_at_ms >= DAY_MS {
                self.record_ok(
                    "controller.getSession",
                    json!({ "sessionId": session_id }),
                    Value::Null,
                );
                if let Some(entry) = self.pending_starts.get_mut(idx) {
                    entry.status = "sent".to_owned();
                }
                self.summary.pending_start_completed = Some("sent".to_owned());
                self.record_ok(
                    "work-items.completePendingRunStart",
                    json!([{ "kickoffKey": kickoff_key, "status": "sent" }]),
                    json!({ "status": "sent" }),
                );
            }
        }

        let _ = self.claim_deferred_decisions(
            OWNER_ID,
            RUN_CLAIM_LIMIT,
            now_ms,
            lease_expires_at,
            Some(true),
        );
        let run_slot_limit = RUN_CLAIM_LIMIT.saturating_sub(pending_count);
        let run_decisions = self.claim_deferred_decisions(
            OWNER_ID,
            run_slot_limit,
            now_ms,
            lease_expires_at,
            Some(true),
        );
        let mut all_claimed_run = Vec::new();
        for d in &self.decisions {
            if d.status == "claimed"
                && d.lease_owner.as_deref() == Some(OWNER_ID)
                && is_run_bearing(&d.decision_type)
            {
                all_claimed_run.push(d.clone());
            }
        }
        let _ = run_decisions;

        let bookkeeping_decisions = self.claim_deferred_decisions(
            OWNER_ID,
            BOOKKEEPING_CLAIM_LIMIT,
            now_ms,
            lease_expires_at,
            Some(false),
        );

        for decision in all_claimed_run {
            if decision.decision_type == "sendMessage" {
                self.complete_deferred_decision(&decision);
            } else {
                self.propose_deferred_decision(&decision);
            }
        }

        for decision in bookkeeping_decisions {
            match decision.decision_type.as_str() {
                "transition" => {
                    let board = decision
                        .payload
                        .get("board")
                        .and_then(Value::as_str)
                        .unwrap_or(WORK_BOARD);
                    let stage = decision
                        .payload
                        .get("stage")
                        .and_then(Value::as_str)
                        .unwrap_or(WORK_INITIAL_PHASE);
                    let reenter = decision
                        .payload
                        .get("reenter")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let message = decision.payload.get("message");
                    match self.request_move(
                        &decision.work_item_id,
                        board,
                        stage,
                        "rule_transition",
                        reenter,
                        message,
                    ) {
                        Ok(_) => self.complete_deferred_decision(&decision),
                        Err(err) => self.fail_deferred_decision(&decision, &err),
                    }
                }
                "upsertLinkedWorkItem" => match self.execute_upsert_linked(&decision) {
                    Ok(()) => self.complete_deferred_decision(&decision),
                    Err(err) => self.fail_deferred_decision(&decision, &err),
                },
                _ => {
                    let msg = self.unmodelled(
                        &format!("dispatcher.{}", decision.decision_type),
                        decision.payload.clone(),
                    );
                    self.fail_deferred_decision(&decision, &msg);
                }
            }
        }
    }

    fn drain_events(&mut self, scenario: &str, out: &mut Vec<Value>) {
        for call in self.engine_calls.drain(..) {
            out.push(call.to_event(scenario));
        }
        for call in self.calls.drain(..) {
            out.push(call.to_event(scenario));
        }
    }
}

fn run_drive_scenario(scenario: &str) -> Result<(Vec<Value>, Value)> {
    let mut h = OracleHarness::new(OracleMode::Drive, scenario);
    let project_id = h.create_project("Oracle");
    let item = h.upsert_item(
        "Seed item",
        WORK_BOARD,
        vec![WORK_INITIAL_PHASE.to_owned()],
        None,
        Map::new(),
        None,
    );
    let mut events = Vec::new();
    events.push(json!({
        "scenario": scenario,
        "event": "begin",
        "now": h.clock.plain_now(),
    }));
    let steps: Vec<i64> = match scenario {
        "lanes-one-each" => {
            h.commit_decision(
                &item.id,
                item.revision,
                json!({
                    "type": "invokeSkill",
                    "idempotencyKey": "k-auto",
                    "role": "r",
                    "skillName": "s",
                    "arguments": "x"
                }),
                None,
            )?;
            h.commit_decision(
                &item.id,
                item.revision,
                json!({
                    "type": "sendMessage",
                    "idempotencyKey": "k-inter",
                    "role": "r",
                    "message": "m"
                }),
                Some(actor_system()),
            )?;
            h.commit_decision(
                &item.id,
                item.revision,
                json!({
                    "type": "transition",
                    "idempotencyKey": "k-book",
                    "board": WORK_BOARD,
                    "stage": "planning"
                }),
                None,
            )?;
            vec![0]
        }
        "expired-lease" => {
            h.commit_decision(
                &item.id,
                item.revision,
                json!({
                    "type": "invokeSkill",
                    "idempotencyKey": "k-exp",
                    "role": "r",
                    "skillName": "s",
                    "arguments": "x"
                }),
                None,
            )?;
            let claimed =
                h.claim_deferred_decisions("owner-0", 1, h.clock.now_ms(), START_MS - 1_000, None);
            if claimed.len() != 1 {
                bail!("seed: expected one claimed decision, got {}", claimed.len());
            }
            vec![0]
        }
        "stale-binding" => {
            h.prepare_run_start(&item.id, "k-start", "s-gone", "t-gone", "b");
            vec![0, DAY_MS + SWEEP_MS]
        }
        other => bail!("unknown scenario {other}"),
    };

    for (cycle, advance_ms) in steps.into_iter().enumerate() {
        h.clock.advance(advance_ms);
        events.push(json!({
            "scenario": scenario,
            "event": "cycle",
            "cycle": cycle,
            "now": h.clock.plain_now(),
        }));
        h.run_once();
        h.drain_events(scenario, &mut events);
    }
    events.push(json!({
        "scenario": scenario,
        "event": "end",
        "scope": { "orgId": ORG, "factoryProjectId": project_id },
    }));
    Ok((events, h.summary.to_json()))
}

fn seed_resume_routed(h: &mut OracleHarness, item: &WorkItem, enabled: bool) -> Result<Vec<i64>> {
    let route = h.create_intake_route("Issues to planning", enabled, WORK_BOARD, "planning");
    let source_key = "acme/widgets#21";
    let mut meta = Map::new();
    meta.insert("intakeRouteId".to_owned(), Value::String(route.id));
    meta.insert(
        "factoryRuleMaterializationKey".to_owned(),
        Value::String("k-resume".to_owned()),
    );
    h.upsert_item(
        "Routed issue",
        WORK_BOARD,
        vec![WORK_INITIAL_PHASE.to_owned()],
        Some(external_source("github-issue", source_key)),
        meta,
        Some("preserve"),
    );
    h.commit_decision(
        &item.id,
        item.revision,
        json!({
            "type": "upsertLinkedWorkItem",
            "idempotencyKey": "k-resume",
            "board": WORK_BOARD,
            "stage": "planning",
            "source": "github-issue",
            "sourceKey": source_key,
            "title": "Routed issue",
            "url": null
        }),
        Some(actor_system()),
    )?;
    Ok(vec![0])
}

fn run_route_effects_scenario(
    scenario: &str,
) -> Result<(Vec<Value>, Option<WorkItem>, Vec<WorkItem>)> {
    let mut h = OracleHarness::new(OracleMode::RouteEffects, scenario);
    let _ = h.create_project("Effects");
    let item = h.upsert_item(
        "Effects item",
        WORK_BOARD,
        vec![WORK_INITIAL_PHASE.to_owned()],
        None,
        Map::new(),
        None,
    );
    let mut events = Vec::new();
    events.push(json!({
        "scenario": scenario,
        "event": "begin",
        "now": h.clock.plain_now(),
    }));
    let steps: Vec<i64> = match scenario {
        "transition-applies" => {
            h.commit_decision(
                &item.id,
                item.revision,
                json!({
                    "type": "transition",
                    "idempotencyKey": "k-move",
                    "board": WORK_BOARD,
                    "stage": "planning"
                }),
                Some(actor_system()),
            )?;
            vec![0]
        }
        "transition-message" => {
            h.commit_decision(
                &item.id,
                item.revision,
                json!({
                    "type": "transition",
                    "idempotencyKey": "k-msg",
                    "board": WORK_BOARD,
                    "stage": "planning",
                    "reenter": true,
                    "message": { "text": "Start planning" }
                }),
                Some(actor_system()),
            )?;
            vec![0]
        }
        "keep-reconciled" => {
            let source_key = "acme/widgets#7";
            h.upsert_item(
                "Linked issue",
                WORK_BOARD,
                vec![WORK_INITIAL_PHASE.to_owned()],
                Some(external_source("github-issue", source_key)),
                Map::new(),
                Some("preserve"),
            );
            h.commit_decision(
                &item.id,
                item.revision,
                json!({
                    "type": "upsertLinkedWorkItem",
                    "idempotencyKey": "k-keep",
                    "board": WORK_BOARD,
                    "stage": "planning",
                    "source": "github-issue",
                    "sourceKey": source_key,
                    "title": "Linked issue",
                    "url": null
                }),
                Some(actor_system()),
            )?;
            vec![0]
        }
        "create-linked" => {
            h.commit_decision(
                &item.id,
                item.revision,
                json!({
                    "type": "upsertLinkedWorkItem",
                    "idempotencyKey": "k-create",
                    "board": WORK_BOARD,
                    "stage": "planning",
                    "source": "github-issue",
                    "sourceKey": "acme/widgets#9",
                    "title": "Created issue",
                    "url": null
                }),
                Some(actor_system()),
            )?;
            vec![0]
        }
        "resume-routed" => seed_resume_routed(&mut h, &item, true)?,
        "resume-routed-disabled" => seed_resume_routed(&mut h, &item, false)?,
        "linear-renamed" => {
            let mut meta = Map::new();
            meta.insert(
                "linearIssueId".to_owned(),
                Value::String("lin-1".to_owned()),
            );
            h.upsert_item(
                "Renamed linear issue",
                WORK_BOARD,
                vec![WORK_INITIAL_PHASE.to_owned()],
                Some(external_source("linear-issue", "LIN-OLD")),
                meta,
                Some("preserve"),
            );
            h.commit_decision(
                &item.id,
                item.revision,
                json!({
                    "type": "upsertLinkedWorkItem",
                    "idempotencyKey": "k-linear",
                    "board": WORK_BOARD,
                    "stage": "planning",
                    "source": "linear-issue",
                    "sourceKey": "LIN-NEW",
                    "title": "Renamed linear issue",
                    "url": null,
                    "metadata": { "linearIssueId": "lin-1" }
                }),
                Some(actor_system()),
            )?;
            vec![0]
        }
        "attach-source-direct" => {
            let card = h.upsert_item(
                "Attach target",
                WORK_BOARD,
                vec!["planning".to_owned()],
                Some(external_source("github-issue", "acme/widgets#40")),
                Map::new(),
                Some("preserve"),
            );
            let _owner = h.upsert_item(
                "Owner",
                WORK_BOARD,
                vec!["planning".to_owned()],
                Some(external_source("github-pr", "acme/widgets#41")),
                Map::new(),
                Some("preserve"),
            );
            let _ = h.attach_source(
                &card.id,
                external_source("github-pr", "acme/widgets#42"),
                Some(card.revision),
            );
            let _ = h.attach_source(
                &card.id,
                external_source("github-pr", "acme/widgets#42"),
                None,
            );
            let _ = h.attach_source(
                &card.id,
                external_source("github-pr", "acme/widgets#41"),
                None,
            );
            let _ = h.attach_source(
                &card.id,
                external_source("github-pr", "acme/widgets#43"),
                Some(1),
            );
            let _ = h.attach_source(
                ZERO_UUID,
                external_source("github-pr", "acme/widgets#44"),
                None,
            );
            vec![0]
        }
        "attach-pull-request" => {
            let issue = h.upsert_item(
                "Issue to attach to",
                WORK_BOARD,
                vec!["planning".to_owned()],
                Some(external_source("github-issue", "acme/widgets#9")),
                Map::new(),
                Some("preserve"),
            );
            h.commit_decision(
                &item.id,
                item.revision,
                json!({
                    "type": "upsertLinkedWorkItem",
                    "idempotencyKey": "k-attach",
                    "board": WORK_BOARD,
                    "stage": "planning",
                    "source": "github-pr",
                    "sourceKey": "acme/widgets#10",
                    "title": "Pull request",
                    "url": null,
                    "attachTo": { "workItemId": issue.id }
                }),
                Some(actor_system()),
            )?;
            vec![0]
        }
        other => bail!("unknown scenario {other}"),
    };

    for (cycle, advance_ms) in steps.into_iter().enumerate() {
        h.clock.advance(advance_ms);
        events.push(json!({
            "scenario": scenario,
            "event": "cycle",
            "cycle": cycle,
            "now": h.clock.plain_now(),
        }));
        h.run_once();
        h.drain_events(scenario, &mut events);
    }
    let persisted = h.get_item(&item.id);
    events.push(json!({
        "scenario": scenario,
        "event": "item",
        "item": persisted.as_ref().map_or(Value::Null, WorkItem::to_json),
    }));
    h.drain_events(scenario, &mut events);
    let all_items: Vec<WorkItem> = h.items.values().cloned().collect();
    Ok((events, persisted, all_items))
}

fn parse_mode(value: &str) -> Result<OracleMode> {
    match value {
        "drive" | "drive.mjs" => Ok(OracleMode::Drive),
        "route-effects" | "route-effects.mjs" => Ok(OracleMode::RouteEffects),
        other => bail!("unknown dispatcher oracle mode: {other}"),
    }
}

fn main() -> Result<()> {
    let mut mode = match std::env::var("DRIVER") {
        Ok(val) if !val.is_empty() => parse_mode(&val)?,
        _ => OracleMode::Drive,
    };
    let mut summary_only = false;
    let mut scenarios = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--mode" => {
                let value = args.next().context("missing value for --mode")?;
                mode = parse_mode(&value)?;
            }
            "--summary" => {
                summary_only = true;
            }
            other if other.starts_with("--") => bail!("unknown option: {other}"),
            scenario => scenarios.push(scenario.to_owned()),
        }
    }
    if scenarios.is_empty() {
        let defaults = match mode {
            OracleMode::Drive => DRIVE_SCENARIOS,
            OracleMode::RouteEffects => ROUTE_EFFECTS_SCENARIOS,
        };
        scenarios.extend(defaults.iter().map(|s| (*s).to_owned()));
    }

    let mut stdout = io::stdout().lock();
    for scenario in &scenarios {
        match mode {
            OracleMode::Drive => {
                let (events, summary) = run_drive_scenario(scenario)?;
                if summary_only {
                    writeln!(stdout, "{summary}")?;
                } else {
                    for event in events {
                        writeln!(stdout, "{event}")?;
                    }
                }
            }
            OracleMode::RouteEffects => {
                let (events, _, _) = run_route_effects_scenario(scenario)?;
                for event in events {
                    writeln!(stdout, "{event}")?;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        DRIVE_SCENARIOS, ROUTE_EFFECTS_SCENARIOS, START_MS, format_iso_utc, run_drive_scenario,
        run_route_effects_scenario,
    };
    use serde_json::Value;

    #[test]
    fn clock_formats_iso_utc_timestamps() {
        assert_eq!(format_iso_utc(START_MS), "2026-06-01T00:00:00.000Z");
        assert_eq!(format_iso_utc(0), "1970-01-01T00:00:00.000Z");
    }

    #[test]
    fn drive_scenarios_match_replay_outcomes() -> Result<(), Box<dyn std::error::Error>> {
        for scenario in DRIVE_SCENARIOS {
            let (events, summary) = run_drive_scenario(scenario)?;
            assert!(!events.is_empty());
            assert_eq!(summary["scenario"], *scenario);
            match *scenario {
                "lanes-one-each" => {
                    let settlements = summary["settlements"]
                        .as_array()
                        .ok_or("missing settlements")?;
                    assert_eq!(settlements.len(), 3);
                    assert_eq!(settlements[0]["idempotencyKey"], "k-auto");
                    assert_eq!(settlements[0]["operation"], "proposeDeferredDecision");
                    assert_eq!(settlements[1]["idempotencyKey"], "k-inter");
                    assert_eq!(settlements[1]["operation"], "completeDeferredDecision");
                    assert_eq!(settlements[2]["idempotencyKey"], "k-book");
                    assert_eq!(settlements[2]["operation"], "failDeferredDecision");
                    assert_eq!(
                        settlements[2]["lastError"],
                        "driver: boardEngine.requestMove is not modelled"
                    );
                }
                "expired-lease" => {
                    let settlements = summary["settlements"]
                        .as_array()
                        .ok_or("missing settlements")?;
                    assert_eq!(settlements.len(), 1);
                    assert_eq!(settlements[0]["idempotencyKey"], "k-exp");
                    assert_eq!(settlements[0]["status"], "proposed");
                }
                "stale-binding" => {
                    assert_eq!(summary["pendingStartKickoffKey"], "k-start");
                    assert_eq!(summary["pendingStartCompleted"], "sent");
                }
                _ => return Err("unexpected scenario".into()),
            }
        }
        Ok(())
    }

    #[test]
    fn route_effects_scenarios_cover_all_nine_paths() -> Result<(), Box<dyn std::error::Error>> {
        for scenario in ROUTE_EFFECTS_SCENARIOS {
            let (events, persisted, all_items) = run_route_effects_scenario(scenario)?;
            assert!(!events.is_empty());
            match *scenario {
                "transition-applies" => {
                    let item = persisted.ok_or("missing persisted item")?;
                    assert_eq!(item.stages, vec!["planning".to_owned()]);
                }
                "transition-message" => {
                    let item = persisted.ok_or("missing persisted item")?;
                    assert_eq!(item.stages, vec!["planning".to_owned()]);
                    let queued = events.iter().any(|ev| {
                        ev["op"] == "work-items.commitRuleEvaluation"
                            && ev["args"][0]["decisions"][0]["type"] == "sendMessage"
                    });
                    assert!(queued);
                }
                "keep-reconciled" => {
                    let linked = all_items
                        .iter()
                        .find(|i| i.title == "Linked issue")
                        .ok_or("missing linked issue")?;
                    assert_eq!(linked.stages, vec!["planning".to_owned()]);
                }
                "create-linked" => {
                    let created = all_items
                        .iter()
                        .find(|i| i.title == "Created issue")
                        .ok_or("missing created issue")?;
                    assert_eq!(created.stages, vec!["planning".to_owned()]);
                }
                "resume-routed" => {
                    let routed = all_items
                        .iter()
                        .find(|i| i.title == "Routed issue")
                        .ok_or("missing routed issue")?;
                    assert_eq!(routed.stages, vec!["planning".to_owned()]);
                    assert!(routed.metadata.contains_key("intakeRouteId"));
                }
                "resume-routed-disabled" => {
                    let routed = all_items
                        .iter()
                        .find(|i| i.title == "Routed issue")
                        .ok_or("missing routed issue")?;
                    assert_eq!(routed.stages, vec!["intake".to_owned()]);
                }
                "linear-renamed" => {
                    let renamed = all_items
                        .iter()
                        .find(|i| i.title == "Renamed linear issue")
                        .ok_or("missing renamed issue")?;
                    assert_eq!(renamed.stages, vec!["planning".to_owned()]);
                    assert_eq!(
                        renamed
                            .external_source
                            .as_ref()
                            .and_then(|s| s.get("key"))
                            .and_then(Value::as_str),
                        Some("LIN-NEW")
                    );
                }
                "attach-source-direct" => {
                    let attach_events: Vec<&Value> = events
                        .iter()
                        .filter(|ev| ev["op"] == "work-items.attachSource")
                        .collect();
                    assert_eq!(attach_events.len(), 5);
                    assert!(attach_events[0].get("result").is_some());
                    assert!(attach_events[1].get("result").is_some());
                    assert!(attach_events[2].get("error").is_some());
                    assert!(attach_events[3].get("error").is_some());
                    assert!(attach_events[4].get("error").is_some());
                }
                "attach-pull-request" => {
                    let issue = all_items
                        .iter()
                        .find(|i| i.title == "Issue to attach to")
                        .ok_or("missing issue")?;
                    assert_eq!(issue.attached_sources.len(), 1);
                    assert_eq!(issue.attached_sources[0]["key"], "acme/widgets#10");
                }
                _ => return Err("unexpected scenario".into()),
            }
        }
        Ok(())
    }
}
