use serde_json::{Value, };

use crate::decisions::js_compat::{js_string_len, js_trim};
use crate::decisions::query::is_uuid;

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunRequest {
    pub request_id: String,
    pub expected_revision: u64,
    pub role: String,
    pub skill_name: String,
    pub arguments: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvokeSkill {
    pub idempotency_key: String,
    pub role: String,
    pub skill_name: String,
    pub arguments: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkItemRef {
    pub id: String,
    pub title: String,
    pub board_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitInput {
    pub work_item_id: String,
    pub ingress_identity: String,
    pub expected_revision: u64,
    pub decision: InvokeSkill,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CommitOutcome {
    Missing,
    Stale,
    Committed(Value),
    Replayed(Value),
}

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

#[derive(Clone, Debug, PartialEq)]
pub struct RunResponse {
    pub status: u16,
    pub body: Value,
}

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

fn non_empty_trimmed(value: &Value, max: usize) -> Option<String> {
    let trimmed = js_trim(value.as_str()?);
    let length = js_string_len(trimmed);
    (1..=max).contains(&length).then(|| trimmed.to_owned())
}

fn trimmed_uuid(value: &Value) -> Option<String> {
    let trimmed = js_trim(value.as_str()?);
    is_uuid(trimmed).then(|| trimmed.to_owned())
}

fn expected_revision(value: &Value) -> Option<u64> {
    const MAX_SAFE: u64 = 9_007_199_254_740_991;
    if let Some(whole) = value.as_u64() {
        return (1..=MAX_SAFE).contains(&whole).then_some(whole);
    }
    let float = value.as_f64()?;
    let in_range = float.fract() == 0.0 && (1.0..=MAX_SAFE as f64).contains(&float);
    in_range.then_some(float as u64)
}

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

fn stored_arguments_match(stored: Option<&Value>, request: Option<&str>) -> bool {
    match (stored.filter(|value| !value.is_null()), request) {
        (None, None) => true,
        (Some(Value::String(stored)), Some(request)) => stored == request,
        _ => false,
    }
}
