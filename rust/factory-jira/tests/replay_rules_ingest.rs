//! Replays `fixtures/rules_ingest.json` (captured from the installed `integrations/jira/rules.js`
//! `JiraRules.ingest` against a logging fake store) against `factory_jira::rules_ingest::ingest`.
//! Every case is checked for the captured result, the captured storage call sequence, and the
//! captured `commitRuleEvaluation` fields. The store, rule and observed-change seams are fakes that
//! serve the captured responses; the rule per case is the captured `issueObserved` override.

use std::cell::RefCell;

use factory_jira::issue_ingress::IngressIssue;
use factory_jira::rules_ingest::{
    CommitRequest, CommitStatus, IngestError, IngestInput, IngestStatus, IngestStore,
    ObservedChange, ObservedChangeInput, Outcome, RuleFailure, RuleSource, Scope, SharedItem,
    ingest,
};
use serde_json::{Value, json};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/rules_ingest.json")).unwrap_or_default()
}

fn case_named(name: &str) -> Value {
    let doc = fixture();
    doc["cases"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .find(|c| c["name"] == name)
        .unwrap_or_default()
}

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_owned()
}

fn issue_from(value: &Value) -> IngressIssue {
    IngressIssue {
        id: text(value, "id"),
        identifier: text(value, "identifier"),
        title: text(value, "title"),
        url: text(value, "url"),
        state: text(value, "state"),
        state_type: text(value, "stateType"),
        priority_label: text(value, "priorityLabel"),
        assignee: value["assignee"].as_str().map(str::to_owned),
        author: value["author"].as_str().map(str::to_owned),
        project: value["project"].as_str().map(str::to_owned),
        site: value["site"].as_str().map(str::to_owned),
        labels: value["labels"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|l| l.as_str().map(str::to_owned))
            .collect(),
        created_at: text(value, "createdAt"),
        updated_at: text(value, "updatedAt"),
    }
}

fn shared_item(value: &Value) -> SharedItem {
    SharedItem {
        id: text(value, "id"),
        revision: value["revision"].as_u64().unwrap_or_default(),
        external_id: value["externalSource"]["externalId"]
            .as_str()
            .map(str::to_owned),
        external_url: value["externalSource"]["url"].as_str().map(str::to_owned),
        raw: value.clone(),
    }
}

fn commit_status(name: &str) -> CommitStatus {
    match name {
        "stale" => CommitStatus::Stale,
        "replayed" => CommitStatus::Replayed,
        "missing" => CommitStatus::Missing,
        _ => CommitStatus::Committed,
    }
}

fn outcome_json(outcome: &Outcome) -> Value {
    match outcome {
        Outcome::Accepted => json!({ "status": "accepted" }),
        Outcome::Rejected { code, reason } => {
            json!({ "status": "rejected", "code": code, "reason": reason })
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Failed;

/// Logs each storage call by its JS method name and serves the scripted items and commit statuses.
struct FakeStore<'a> {
    project_exists: bool,
    items: Vec<SharedItem>,
    fresh: Vec<SharedItem>,
    script: RefCell<Vec<CommitStatus>>,
    log: &'a RefCell<Vec<String>>,
    commits: RefCell<Vec<Value>>,
}

impl IngestStore for FakeStore<'_> {
    type Error = Failed;

    fn project_exists(&self, _org_id: &str, _project_id: &str) -> Result<bool, Failed> {
        Ok(self.project_exists)
    }
    fn copy_legacy_cards(
        &self,
        _org_id: &str,
        _project_id: &str,
        _ids: &[String],
    ) -> Result<(), Failed> {
        self.log.borrow_mut().push("copyLegacyCards".to_owned());
        Ok(())
    }
    fn list_shared(&self, _org_id: &str, _project_id: &str) -> Result<Vec<SharedItem>, Failed> {
        self.log.borrow_mut().push("listShared".to_owned());
        Ok(self.items.clone())
    }
    fn get(&self, _org_id: &str, id: &str) -> Result<Option<SharedItem>, Failed> {
        self.log.borrow_mut().push("get".to_owned());
        Ok(self.fresh.iter().find(|item| item.id == id).cloned())
    }
    fn commit_rule_evaluation(&self, request: &CommitRequest<'_>) -> Result<CommitStatus, Failed> {
        self.log
            .borrow_mut()
            .push("commitRuleEvaluation".to_owned());
        self.commits.borrow_mut().push(json!({
            "workItemId": request.work_item_id,
            "ingress": { "identity": request.ingress_identity },
            "expectedRevision": request.expected_revision,
            "outcome": outcome_json(&request.outcome),
            "decisions": request.decisions,
        }));
        let mut script = self.script.borrow_mut();
        Ok(if script.is_empty() {
            CommitStatus::Committed
        } else {
            script.remove(0)
        })
    }
}

/// The rule per captured case: `None` when no override runs, otherwise the `issueObserved` result.
#[derive(Clone)]
enum FakeRule {
    None,
    Decision(Value),
    Failure(RuleFailure),
}

struct FakeRules {
    rule: FakeRule,
}

impl RuleSource for FakeRules {
    type Error = Failed;

    fn evaluate(
        &self,
        _event: &str,
        _context: &Value,
    ) -> Option<Result<Option<Value>, RuleFailure>> {
        match &self.rule {
            FakeRule::None => None,
            FakeRule::Decision(value) => Some(Ok(Some(value.clone()))),
            FakeRule::Failure(failure) => Some(Err(failure.clone())),
        }
    }
    /// The original validator rejects `ok` as an unsupported decision type (captured).
    fn validate_decision(&self, decision: &Value, _board: Option<&Value>) -> Result<Value, String> {
        match decision["type"].as_str() {
            Some("ok") => Err("Factory rule decision type is unsupported.".to_owned()),
            _ => Ok(decision.clone()),
        }
    }
    fn owned_by_deployment(&self, _event: &str, _board: Option<&str>) -> bool {
        false
    }
    fn route(&self, _context: &Value, _scope: &Scope<'_>) -> Result<Option<Value>, Failed> {
        Ok(None)
    }
}

struct FakeObserved<'a> {
    log: &'a RefCell<Vec<String>>,
}

impl ObservedChange for FakeObserved<'_> {
    type Error = Failed;

    fn commit(&self, _change: &ObservedChangeInput<'_>) -> Result<(), Failed> {
        self.log.borrow_mut().push("syncCard".to_owned());
        Ok(())
    }
}

/// The captured rule override per case name (the `rules` option in the capture script).
fn rule_for(name: &str) -> FakeRule {
    match name {
        "rule_ok_decision_committed" => FakeRule::Decision(json!({ "type": "ok" })),
        "rule_reject" => {
            FakeRule::Decision(json!({ "type": "reject", "code": "not_allowed", "reason": "no" }))
        }
        "rule_error_message" => FakeRule::Failure(RuleFailure::Error("boom".to_owned())),
        "rule_error_message_truncated" => FakeRule::Failure(RuleFailure::Error("x".repeat(2500))),
        "rule_non_error_throw" => FakeRule::Failure(RuleFailure::NonError),
        "rule_timeout_real_5s" => FakeRule::Failure(RuleFailure::Timeout),
        _ => FakeRule::None,
    }
}

fn scope_of(doc: &Value) -> (String, String, String) {
    (
        text(&doc["scope"], "orgId"),
        text(&doc["scope"], "factoryProjectId"),
        text(&doc["scope"], "userId"),
    )
}

/// Outcome of one replayed case: result, call-log methods, and captured call args.
type RunOutcome = (
    Result<(IngestStatus, usize), IngestError<Failed>>,
    Vec<String>,
    Vec<Value>,
);

fn run_case(name: &str) -> RunOutcome {
    let doc = fixture();
    let case = case_named(name);
    let input = &case["input"];
    let issues: Vec<IngressIssue> = input["issues"]
        .as_array()
        .into_iter()
        .flatten()
        .map(issue_from)
        .collect();
    let items: Vec<SharedItem> = input["items"]
        .as_array()
        .into_iter()
        .flatten()
        .map(shared_item)
        .collect();
    let fresh: Vec<SharedItem> = input["fresh"]
        .as_object()
        .into_iter()
        .flat_map(|m| m.values())
        .map(shared_item)
        .collect();
    let script: Vec<CommitStatus> = input["commits"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(commit_status)
        .collect();
    let log = RefCell::new(Vec::new());
    let store = FakeStore {
        project_exists: input["projectExists"].as_bool().unwrap_or(true),
        items,
        fresh,
        script: RefCell::new(script),
        log: &log,
        commits: RefCell::new(Vec::new()),
    };
    let rules = FakeRules {
        rule: rule_for(name),
    };
    let observed = FakeObserved { log: &log };
    let (org_id, project_id, user_id) = scope_of(&doc);
    let scope = Scope {
        org_id: &org_id,
        project_id: &project_id,
        user_id: &user_id,
    };
    let out = ingest(
        &store,
        &rules,
        &observed,
        &IngestInput {
            scope,
            issues: &issues,
        },
    );
    let commits = store.commits.borrow().clone();
    (out, log.into_inner(), commits)
}

/// Asserts a case against its captured result, call sequence and commit arguments.
fn assert_case(name: &str) {
    let case = case_named(name);
    let (out, log, commits) = run_case(name);

    match case.get("thrown").and_then(Value::as_str) {
        Some(message) => assert_eq!(
            out,
            Err(IngestError::StaleExhausted(message.to_owned())),
            "{name} throws"
        ),
        None => {
            let (status, ingested) = match out {
                Ok(pair) => pair,
                Err(e) => {
                    assert_eq!(
                        Ok::<(), String>(()),
                        Err(format!("{name} failed: {e:?}")),
                        "{name} ingests"
                    );
                    return;
                }
            };
            let status = match status {
                IngestStatus::Committed => "committed",
                IngestStatus::Replayed => "replayed",
                IngestStatus::Missing => "missing",
            };
            assert_eq!(
                json!({ "status": status, "ingested": ingested }),
                case["result"],
                "{name} result"
            );
        }
    }

    let captured = case["calls"].as_array().cloned().unwrap_or_default();
    let expected_methods: Vec<&str> = captured
        .iter()
        .filter_map(|c| c["method"].as_str())
        .collect();
    let actual_methods: Vec<&str> = log.iter().map(String::as_str).collect();
    assert_eq!(actual_methods, expected_methods, "{name} call sequence");

    let captured_commits: Vec<Value> = captured
        .iter()
        .filter(|c| c["method"] == "commitRuleEvaluation")
        .map(|c| {
            json!({
                "workItemId": c["args"]["workItemId"],
                "ingress": c["args"]["ingress"],
                "expectedRevision": c["args"]["expectedRevision"],
                "outcome": c["args"]["outcome"],
                "decisions": c["args"]["decisions"],
            })
        })
        .collect();
    assert_eq!(commits, captured_commits, "{name} commit arguments");
}

#[test]
fn project_missing_writes_nothing() {
    assert_case("missing_project");
}

#[test]
fn new_open_issue_commits_without_related_item() {
    assert_case("new_open_issue_committed");
}

#[test]
fn closed_issue_without_item_is_missing_and_not_committed() {
    assert_case("closed_issue_without_item_is_missing");
}

#[test]
fn replayed_commit_reports_replayed() {
    assert_case("replayed_status");
}

#[test]
fn observed_related_item_commits_then_syncs_card() {
    assert_case("observed_related_item_committed");
}

#[test]
fn stale_commit_rereads_and_commits_at_fresh_revision() {
    assert_case("stale_then_committed");
}

#[test]
fn stale_with_vanished_item_is_missing() {
    assert_case("stale_when_item_gone_is_missing");
}

#[test]
fn stale_retries_exhaust_after_three_attempts() {
    assert_case("stale_exhausted_throws");
}

#[test]
fn ok_decision_is_rejected_as_unsupported() {
    assert_case("rule_ok_decision_committed");
}

#[test]
fn rule_reject_is_recorded_as_rejected_outcome() {
    assert_case("rule_reject");
}

#[test]
fn rule_error_message_is_recorded_verbatim() {
    assert_case("rule_error_message");
}

#[test]
fn rule_error_reason_is_truncated_to_two_thousand_units() {
    assert_case("rule_error_message_truncated");
}

#[test]
fn non_error_throw_uses_generic_reason() {
    assert_case("rule_non_error_throw");
}

#[test]
fn rule_timeout_is_recorded_as_timeout() {
    assert_case("rule_timeout_real_5s");
}

#[test]
fn mixed_batch_aggregates_committed_over_missing() {
    assert_case("mixed_committed_and_missing");
}

#[test]
fn all_missing_batch_is_missing() {
    assert_case("all_missing");
}
