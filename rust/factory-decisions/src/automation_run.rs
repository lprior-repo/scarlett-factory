//! Automation-run ingress (`routes/automation-runs.js`): body contract, seat check, rule-evaluation
//! commit, replay-collision check, audit trail and status mapping.
//!
//! Work-item lookup, board definitions and the rule-evaluation commit sit behind
//! [`AutomationRunStore`] and [`BoardSeats`]; see `rust/MAP.md` § factory-decisions.

use serde_json::{Map, Value, json};

use crate::js_compat::{js_string_len, js_trim};
use crate::query::is_uuid;

const REQUEST_KEYS: [&str; 5] = [
    "requestId",
    "expectedRevision",
    "role",
    "skillName",
    "arguments",
];
const MAX_ROLE_LEN: usize = 32;
const MAX_SKILL_LEN: usize = 128;
const MAX_ARGUMENTS_LEN: usize = 4096;

/// A validated `automationRunStartBodySchema` body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunRequest {
    pub request_id: String,
    pub expected_revision: u64,
    pub role: String,
    pub skill_name: String,
    pub arguments: Option<String>,
}

/// The `invokeSkill` rule decision the ingress commits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvokeSkill {
    pub idempotency_key: String,
    pub role: String,
    pub skill_name: String,
    pub arguments: Option<String>,
}

/// The work item the ingress acts on. `board_id` is `boardForWorkItem(item)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkItemRef {
    pub id: String,
    pub title: String,
    pub board_id: String,
}

/// Input to `commitRuleEvaluation` for one `invokeSkill` decision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitInput {
    pub work_item_id: String,
    pub ingress_identity: String,
    pub expected_revision: u64,
    pub decision: InvokeSkill,
}

/// What `commitRuleEvaluation` reports. `Replayed` and `Committed` carry the stored result object.
#[derive(Clone, Debug, PartialEq)]
pub enum CommitOutcome {
    Missing,
    Stale,
    Committed(Value),
    Replayed(Value),
}

/// Work-item reads and the rule-evaluation commit.
pub trait AutomationRunStore {
    /// `workItems.getForProject`: `None` when the item is missing or belongs to another factory.
    fn work_item(&self, work_item_id: &str) -> Result<Option<WorkItemRef>, String>;
    fn commit_rule_evaluation(&self, input: &CommitInput) -> Result<CommitOutcome, String>;
}

/// Board seat facts, from the board definitions. `None` means the board is unknown.
pub trait BoardSeats {
    /// `workLaneForRole(board, role) !== undefined`.
    fn has_work_lane(&self, board_id: &str, role: &str) -> Option<bool>;
    /// `runner.context` of every phase whose kind is `working`.
    fn working_contexts(&self, board_id: &str) -> Option<Vec<String>>;
}

/// The `factory.run.*` audit event (`#writeAudit`).
#[derive(Clone, Debug, PartialEq)]
pub struct RunAuditEvent {
    pub idempotency_key: String,
    pub action: &'static str,
    pub item_id: String,
    pub item_title: String,
    pub metadata: Value,
}

pub trait RunAuditSink {
    fn record(&self, event: RunAuditEvent) -> Result<(), String>;
}

/// An HTTP response: status code and JSON body.
#[derive(Clone, Debug, PartialEq)]
pub struct RunResponse {
    pub status: u16,
    pub body: Value,
}

/// Validates the body against `automationRunStartBodySchema` (strict: unknown keys reject).
pub fn parse_run_body(body: &Value) -> Option<RunRequest> {
    let object = body.as_object()?;
    if object
        .keys()
        .any(|key| !REQUEST_KEYS.contains(&key.as_str()))
    {
        return None;
    }
    Some(RunRequest {
        request_id: trimmed_uuid(object.get("requestId")?)?,
        expected_revision: expected_revision(object.get("expectedRevision")?)?,
        role: non_empty_trimmed(object.get("role")?, MAX_ROLE_LEN)?,
        skill_name: non_empty_trimmed(object.get("skillName")?, MAX_SKILL_LEN)?,
        arguments: match object.get("arguments") {
            None => None,
            Some(value) => Some(non_empty_trimmed(value, MAX_ARGUMENTS_LEN)?),
        },
    })
}

/// `z.string().trim().min(1).max(max)`; zod counts code points.
fn non_empty_trimmed(value: &Value, max: usize) -> Option<String> {
    let trimmed = js_trim(value.as_str()?);
    let length = js_string_len(trimmed);
    (1..=max).contains(&length).then(|| trimmed.to_owned())
}

fn trimmed_uuid(value: &Value) -> Option<String> {
    let trimmed = js_trim(value.as_str()?);
    is_uuid(trimmed).then(|| trimmed.to_owned())
}

/// `z.number().int().min(1)`: JSON integers, including `2.0`, are accepted. Zod's `int` is a safe
/// integer, so values above `Number.MAX_SAFE_INTEGER` (2^53 - 1) are rejected.
fn expected_revision(value: &Value) -> Option<u64> {
    const MAX_SAFE: u64 = 9_007_199_254_740_991;
    if let Some(whole) = value.as_u64() {
        return (1..=MAX_SAFE).contains(&whole).then_some(whole);
    }
    let float = value.as_f64()?;
    let in_range = float.fract() == 0.0 && (1.0..=MAX_SAFE as f64).contains(&float);
    in_range.then_some(float as u64)
}

/// `boardSeatsRole`: a run for `role` is seated when the board has a work lane for it or a working
/// phase runs in its context. Unknown boards seat nobody.
pub fn board_seats_role(seats: &impl BoardSeats, board_id: &str, role: &str) -> bool {
    let Some(contexts) = seats.working_contexts(board_id) else {
        return false;
    };
    seats.has_work_lane(board_id, role) == Some(true) || contexts.iter().any(|c| c == role)
}

/// `replayMatchesRequest`: whether a replayed evaluation's stored `invokeSkill` describes the same
/// operation as the current request.
pub fn replay_matches_request(result: &Value, item_id: &str, request: &InvokeSkill) -> bool {
    let stored_item = result.get("itemId").filter(|v| !v.is_null());
    if stored_item.is_some_and(|v| v.as_str() != Some(item_id)) {
        return false;
    }
    let prior = result
        .get("decisions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|candidate| {
            candidate.get("type").and_then(Value::as_str) == Some("invokeSkill")
                && candidate.get("idempotencyKey").and_then(Value::as_str)
                    == Some(request.idempotency_key.as_str())
        });
    let Some(prior) = prior else {
        return false;
    };
    prior.get("role").and_then(Value::as_str) == Some(request.role.as_str())
        && prior.get("skillName").and_then(Value::as_str) == Some(request.skill_name.as_str())
        && stored_arguments_match(prior.get("arguments"), request.arguments.as_deref())
}

/// `(prior.arguments ?? undefined) === (request.arguments ?? undefined)`: a stored null or absent value
/// matches only an absent request; any other stored value matches only an equal string, so a number,
/// boolean, object, or empty string is a collision, never a match.
fn stored_arguments_match(stored: Option<&Value>, request: Option<&str>) -> bool {
    match (stored.filter(|value| !value.is_null()), request) {
        (None, None) => true,
        (Some(Value::String(stored)), Some(request)) => stored == request,
        _ => false,
    }
}

/// Inputs for one `POST .../work-items/:workItemId/automation-runs` call.
pub struct RunContext<'a, S, B, A> {
    pub store: &'a S,
    pub seats: &'a B,
    pub audit: &'a A,
}

/// Handles one ingress call. `body` is `None` when the request body is not valid JSON.
pub fn handle_automation_run<S, B, A>(
    context: &RunContext<'_, S, B, A>,
    work_item_id: &str,
    body: Option<&Value>,
) -> Result<RunResponse, String>
where
    S: AutomationRunStore,
    B: BoardSeats,
    A: RunAuditSink,
{
    let Some(body) = body else {
        return Ok(error_response(400, "Invalid JSON body"));
    };
    let Some(request) = parse_run_body(body) else {
        return Ok(error_response(400, "invalid_automation_run_request"));
    };
    let Some(item) = context.store.work_item(work_item_id)? else {
        return Ok(error_response(404, "Work item not found"));
    };
    if !board_seats_role(context.seats, &item.board_id, &request.role) {
        return Ok(error_response(400, "invalid_automation_run_request"));
    }
    let identity = format!("external-orchestrator:{}", request.request_id);
    let decision = InvokeSkill {
        idempotency_key: identity.clone(),
        role: request.role.clone(),
        skill_name: request.skill_name.clone(),
        arguments: request.arguments.clone(),
    };
    let commit = context.store.commit_rule_evaluation(&CommitInput {
        work_item_id: item.id.clone(),
        ingress_identity: identity,
        expected_revision: request.expected_revision,
        decision: decision.clone(),
    })?;
    settle(context.audit, &request, &item, &decision, commit)
}

/// Maps a commit outcome to the response and records the audit events, as the route does after
/// `commitRuleEvaluation`.
fn settle<A: RunAuditSink>(
    audit: &A,
    request: &RunRequest,
    item: &WorkItemRef,
    decision: &InvokeSkill,
    commit: CommitOutcome,
) -> Result<RunResponse, String> {
    let (commit_status, result, replayed) = match commit {
        CommitOutcome::Missing => return Ok(error_response(404, "Work item not found")),
        CommitOutcome::Stale => (
            "stale",
            json!({"status": "rejected", "code": "stale"}),
            false,
        ),
        CommitOutcome::Committed(result) => ("committed", result, false),
        CommitOutcome::Replayed(result) => ("replayed", result, true),
    };
    if replayed && !replay_matches_request(&result, &item.id, decision) {
        let metadata = audit_metadata(
            request,
            commit_status,
            "rejected",
            Some("request_id_conflict"),
        );
        record(audit, "factory.run.rejected", request, item, metadata)?;
        return Ok(RunResponse {
            status: 409,
            body: json!({"status": "rejected", "code": "request_id_conflict", "requestId": request.request_id}),
        });
    }
    let result_status = result_status(&result);
    let code = result.get("code").and_then(Value::as_str);
    let metadata = audit_metadata(request, commit_status, &result_status, code);
    if result_status == "accepted" {
        record(audit, "factory.run.queued", request, item, metadata)?;
        let (status, label) = if replayed {
            (200, "replayed")
        } else {
            (202, "committed")
        };
        return Ok(RunResponse {
            status,
            body: json!({"status": label, "requestId": request.request_id}),
        });
    }
    record(audit, "factory.run.rejected", request, item, metadata)?;
    let mut body = Map::new();
    body.insert("status".to_owned(), json!("rejected"));
    if let Some(code) = code {
        body.insert("code".to_owned(), json!(code));
    }
    body.insert("requestId".to_owned(), json!(request.request_id));
    let status = if code == Some("stale") { 409 } else { 422 };
    Ok(RunResponse {
        status,
        body: Value::Object(body),
    })
}

/// `result.status ?? "accepted"`. A non-string status never equals `"accepted"`.
fn result_status(result: &Value) -> String {
    match result.get("status") {
        None | Some(Value::Null) => "accepted".to_owned(),
        Some(Value::String(status)) => status.clone(),
        Some(_) => String::new(),
    }
}

fn audit_metadata(
    request: &RunRequest,
    commit_status: &str,
    result_status: &str,
    code: Option<&str>,
) -> Value {
    let mut metadata = json!({
        "requestId": request.request_id,
        "role": request.role,
        "skillName": request.skill_name,
        "commitStatus": commit_status,
        "resultStatus": result_status,
    });
    if let (Some(code), Some(object)) = (code, metadata.as_object_mut()) {
        object.insert("code".to_owned(), json!(code));
    }
    metadata
}

fn record<A: RunAuditSink>(
    audit: &A,
    action: &'static str,
    request: &RunRequest,
    item: &WorkItemRef,
    metadata: Value,
) -> Result<(), String> {
    audit.record(RunAuditEvent {
        idempotency_key: format!("{action}:{}", request.request_id),
        action,
        item_id: item.id.clone(),
        item_title: item.title.clone(),
        metadata,
    })
}

fn error_response(status: u16, message: &str) -> RunResponse {
    RunResponse {
        status,
        body: json!({"error": message}),
    }
}
