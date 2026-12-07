//! Replays `retryFactoryDecision` and `resolveFactoryProposal` cases captured from the original JS
//! (`@mastra/factory` `dist/work-items/decision-actions.js`). Capture method: rust/MAP.md.
//!
//! The store double answers from the captured `decisions` rows and returns the captured post-state
//! on success. Only the orchestration (refusal order, call arguments, audit events) is under test.

#[path = "common/board.rs"]
mod board;
mod common;

use std::cell::RefCell;

use board::{BoardTable, record, siblings, work_item};
use chrono::{DateTime, Utc};
use common::{TestResult, cases, check, parse_fixture, text};
use factory_decisions::applicability::{SiblingDecision, WorkItemView};
use factory_decisions::consent::{
    AuditEvent, AuditSink, ConsentOutcome, DecisionStore, ProposalAction, Refusal, Scope,
    WorkItemSource, resolve_factory_proposal, retry_factory_decision,
};
use factory_decisions::decision::DecisionRecord;
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("fixtures/decisions_original.json");
const NOW: &str = "2026-12-07T12:00:00Z";
const USER_ID: &str = "u1";
const PROJECT_ID: &str = "p1";

/// Store double: rows come from the fixture; each mutating method logs its wire call only when the
/// row exists in the state the method needs, mirroring the captured calls.
struct FixtureStore {
    rows: Value,
    post: Value,
    calls: RefCell<Vec<Value>>,
}

impl FixtureStore {
    fn transition(
        &self,
        decision_id: &str,
        need: &str,
        call: Value,
    ) -> Result<Option<DecisionRecord>, String> {
        let Some(row) = self.rows.get(decision_id) else {
            return Ok(None);
        };
        if text(row, "status")? != need {
            return Ok(None);
        }
        self.calls.borrow_mut().push(call);
        record(&self.post).map(Some)
    }
}

impl DecisionStore for FixtureStore {
    fn get(&self, _scope: &Scope, decision_id: &str) -> Result<Option<DecisionRecord>, String> {
        self.rows.get(decision_id).map(record).transpose()
    }

    fn retry(
        &self,
        _scope: &Scope,
        decision_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<DecisionRecord>, String> {
        let call = json!({"op": "retryDeferredDecision", "id": decision_id, "now": now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)});
        self.transition(decision_id, "failed", call)
    }

    fn approve(
        &self,
        _scope: &Scope,
        decision_id: &str,
        _now: DateTime<Utc>,
        user_id: &str,
    ) -> Result<Option<DecisionRecord>, String> {
        let call = json!({"op": "approveDeferredDecision", "id": decision_id, "userId": user_id});
        self.transition(decision_id, "proposed", call)
    }

    fn dismiss(
        &self,
        _scope: &Scope,
        decision_id: &str,
        _now: DateTime<Utc>,
    ) -> Result<Option<DecisionRecord>, String> {
        let call = json!({"op": "dismissDeferredDecision", "id": decision_id});
        self.transition(decision_id, "proposed", call)
    }
}

/// Work items and sibling decisions captured with the case.
struct FixtureItems {
    item: Option<WorkItemView>,
    siblings: Vec<SiblingDecision>,
}

impl WorkItemSource for FixtureItems {
    fn list_by_ids(&self, _scope: &Scope, ids: &[String]) -> Result<Vec<WorkItemView>, String> {
        Ok(self
            .item
            .iter()
            .filter(|item| ids.contains(&item.id))
            .cloned()
            .collect())
    }

    fn list_decisions_for_evaluations(
        &self,
        _scope: &Scope,
        _ids: &[String],
    ) -> Result<Vec<SiblingDecision>, String> {
        Ok(self.siblings.clone())
    }
}

#[derive(Default)]
struct RecordingAudit(RefCell<Vec<AuditEvent>>);

impl AuditSink for RecordingAudit {
    fn record(&self, event: AuditEvent) -> Result<(), String> {
        self.0.borrow_mut().push(event);
        Ok(())
    }
}

/// The wire shape of a consent audit event (`audit.record` payload).
fn audit_wire(event: &AuditEvent) -> Value {
    json!({
        "action": event.action,
        "factoryProjectId": event.factory_project_id,
        "targets": event.targets.iter().map(|t| json!({"type": t.kind, "id": t.id})).collect::<Vec<_>>(),
        "metadata": {"decisionId": event.decision_id, "effect": event.effect},
    })
}

fn scope() -> Scope {
    Scope {
        org_id: "org".to_owned(),
        factory_project_id: PROJECT_ID.to_owned(),
    }
}

fn fixture_store(case: &Value) -> Result<FixtureStore, String> {
    Ok(FixtureStore {
        rows: case["decisions"].clone(),
        post: case["result"]["decision"].clone(),
        calls: RefCell::new(Vec::new()),
    })
}

fn fixture_items(case: &Value) -> Result<FixtureItems, String> {
    let item = match case.get("overtakenItem") {
        None | Some(Value::Null) => None,
        Some(raw) => Some(work_item(raw)?),
    };
    Ok(FixtureItems {
        item,
        siblings: siblings(case.get("siblings"))?,
    })
}

fn now() -> Result<DateTime<Utc>, String> {
    DateTime::parse_from_rfc3339(NOW)
        .map(|at| at.with_timezone(&Utc))
        .map_err(|error| error.to_string())
}

/// Compares an outcome with a captured `result`: a success row, or a refusal's `code` and `message`.
fn check_outcome(name: &str, outcome: &ConsentOutcome, result: &Value) -> TestResult {
    match outcome {
        ConsentOutcome::Ok(decision) => {
            check(&format!("{name} ok"), result["ok"] == true, true)?;
            check(
                &format!("{name} row"),
                decision.row_json(),
                result["decision"].clone(),
            )
        }
        ConsentOutcome::Refused(refusal) => {
            check(&format!("{name} ok"), result["ok"] == true, false)?;
            check_refusal(name, *refusal, result)
        }
    }
}

fn check_refusal(name: &str, refusal: Refusal, result: &Value) -> TestResult {
    check(
        &format!("{name} code"),
        refusal.code().to_owned(),
        text(result, "code")?.to_owned(),
    )?;
    check(
        &format!("{name} message"),
        refusal.message().to_owned(),
        text(result, "message")?.to_owned(),
    )
}

#[test]
fn replay_retry_factory_decision() -> TestResult {
    let doc = parse_fixture(FIXTURE)?;
    let boards = BoardTable::from_json(&doc["stageSemantics"])?;
    for case in cases(&doc["retryFactoryDecision"])? {
        let name = text(case, "name")?;
        let store = fixture_store(case)?;
        let items = fixture_items(case)?;
        let decision_id = text(case, "decisionId")?;
        let outcome =
            retry_factory_decision(&store, &items, &boards, &scope(), decision_id, now()?)
                .map_err(|error| format!("{name}: {error:?}"))?;
        check_outcome(name, &outcome, &case["result"])?;
        check(
            &format!("{name} calls"),
            store.calls.borrow().clone(),
            cases(&case["calls"])?.clone(),
        )?;
    }
    Ok(())
}

#[test]
fn replay_resolve_factory_proposal() -> TestResult {
    let doc = parse_fixture(FIXTURE)?;
    for case in cases(&doc["resolveFactoryProposal"])? {
        let name = text(case, "name")?;
        let store = fixture_store(case)?;
        let audit = RecordingAudit::default();
        let action = match text(case, "action")? {
            "approve" => ProposalAction::Approve,
            _ => ProposalAction::Dismiss,
        };
        let decision_id = text(case, "decisionId")?;
        let outcome = resolve_factory_proposal(
            &store,
            &audit,
            &scope(),
            USER_ID,
            decision_id,
            action,
            now()?,
        )
        .map_err(|error| format!("{name}: {error:?}"))?;
        check_outcome(name, &outcome, &case["result"])?;
        check(
            &format!("{name} calls"),
            store.calls.borrow().clone(),
            cases(&case["calls"])?.clone(),
        )?;
        let events: Vec<Value> = audit.0.borrow().iter().map(audit_wire).collect();
        let want = case
            .get("audit")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        check(&format!("{name} audit"), events, want)?;
    }
    Ok(())
}
