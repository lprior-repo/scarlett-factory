use chrono::{DateTime, SecondsFormat, Utc};
use mastra_contracts::factory_dispatch_errors::FailureCode;
use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq)]
pub struct DecisionRecord {
    pub id: String,
    pub evaluation_id: String,
    pub work_item_id: Option<String>,
    pub status: String,
    pub failure_code: Option<String>,
    pub attempts: u32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
    pub last_error: Option<String>,
    pub decision: Value,
}

impl DecisionRecord {
    pub fn row_json(&self) -> Value {
        json!({
            "id": self.id,
            "evaluationId": self.evaluation_id,
            "workItemId": self.work_item_id,
            "status": self.status,
            "failureCode": self.failure_code,
            "attempts": self.attempts,
            "createdAt": iso_millis(self.created_at),
            "updatedAt": iso_millis(self.updated_at),
            "completedAt": self.completed_at.map(iso_millis),
            "lastError": self.last_error,
            "decision": self.decision,
        })
    }
}

fn iso_millis(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnknownFailureCode(pub String);

pub fn failure_can_retry(code: Option<&str>) -> Result<bool, UnknownFailureCode> {
    match code {
        None => Ok(FailureCode::Unknown.metadata().can_retry),
        Some(raw) => FailureCode::parse(raw)
            .map(|code| code.metadata().can_retry)
            .ok_or_else(|| UnknownFailureCode(raw.to_owned())),
    }
}

pub fn decision_retryable(
    record: &DecisionRecord,
    overtaken: bool,
) -> Result<bool, UnknownFailureCode> {
    if record.status != "failed" || overtaken {
        return Ok(false);
    }
    failure_can_retry(record.failure_code.as_deref())
}

pub fn skill_decision_role(decision: &Value) -> Option<&str> {
    let object = decision.as_object()?;
    if object.get("type")?.as_str()? != "invokeSkill" {
        return None;
    }
    object.get("role")?.as_str()
}

pub fn factory_decision_type(decision: &Value) -> String {
    match decision.get("type").and_then(Value::as_str) {
        Some(kind) => {
            let units: Vec<u16> = kind.encode_utf16().take(64).collect();
            String::from_utf16_lossy(&units)
        }
        None => "unknown".to_owned(),
    }
}
