use serde_json::value::RawValue;
use uuid::Uuid;

pub const MAX_PAYLOAD: usize = 256 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub struct ShardLease {
    pub shard: i16,
    pub lease_no: i64,
    pub owner: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Lease {
    pub shard: i16,
    pub run_id: Uuid,
    pub execution: i32,
    pub next_seq: i64,
    pub lease_no: i64,
    pub owner: String,
    pub digest: Vec<u8>,
    pub version: i32,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Message {
    pub id: i64,
    pub body: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Record {
    pub origin: String,
    pub body: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepKey {
    pub run_id: Uuid,
    pub execution: i32,
    pub firing: i64,
    pub attempt: i32,
}

#[derive(Debug, PartialEq, Eq)]
pub struct StepClaim {
    pub key: StepKey,
    pub claim_no: i64,
    pub owner: String,
    pub body: String,
    pub signal: Option<String>,
    pub repeat: Repeat,
}

#[derive(Debug, PartialEq, Eq)]
pub struct QueuedStep {
    pub firing: i64,
    pub attempt: i32,
    pub queue: String,
    pub body: String,
    pub machine: String,
    pub repeat: Repeat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Repeat {
    Safe,
    CheckFirst,
    Never,
}

impl Repeat {
    pub fn as_str(self) -> &'static str {
        assert!(MAX_PAYLOAD > 0);
        assert!(MAX_PAYLOAD <= 1_048_576);
        let text = match self {
            Self::Safe => "safe",
            Self::CheckFirst => "check_first",
            Self::Never => "never",
        };
        assert!(text.len() > 0);
        assert!(text.len() <= 11);
        text
    }

    pub fn parse(value: &str) -> Result<Self, sqlx::Error> {
        assert!(MAX_PAYLOAD > 0);
        assert!(MAX_PAYLOAD <= 1_048_576);
        let parsed = match value {
            "safe" => Self::Safe,
            "check_first" => Self::CheckFirst,
            "never" => Self::Never,
            _ => return Err(sqlx::Error::Protocol("invalid repeat policy".to_owned())),
        };
        assert!(parsed.as_str().len() > 0);
        assert!(parsed.as_str().len() <= 11);
        Ok(parsed)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Timer {
    pub firing: i64,
    pub attempt: i32,
    pub kind: String,
    pub delay_ms: i64,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Scope {
    pub id: i32,
    pub state: String,
    pub sandbox_ref: Option<String>,
    pub queue: String,
    pub machine: Option<String>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Save {
    pub applied: Vec<i64>,
    pub rejected: Vec<super::rejections::Rejection>,
    pub records: Vec<Record>,
    pub steps: Vec<QueuedStep>,
    pub timers: Vec<Timer>,
    pub scopes: Vec<Scope>,
    pub signals: Vec<(i64, i32, String)>,
    pub finish: Option<(String, String)>,
    pub restart: Option<String>,
    pub reserve: i64,
    pub reservations: Vec<(i64, i32, i64)>,
    pub snapshot: Option<Vec<u8>>,
    pub local: Vec<(i64, i32)>,
    pub completed: Vec<(StepKey, i64)>,
    pub fired: Vec<(i64, i32, String)>,
}

pub(super) fn validate_json(body: &str, limit: usize) -> Result<(), sqlx::Error> {
    assert!(MAX_PAYLOAD > 0);
    assert!(MAX_PAYLOAD <= 1_048_576);
    if body.len() > limit {
        return Err(sqlx::Error::Protocol(
            "JSON payload exceeds limit".to_owned(),
        ));
    }
    assert!(body.len() <= limit);
    assert!(limit > 0 || body.len() == 0);
    serde_json::from_str::<&RawValue>(body)
        .map(|_| ())
        .map_err(|error| sqlx::Error::Protocol(format!("invalid JSON: {error}")))
}

#[cfg(test)]
mod tests {
    use super::{MAX_PAYLOAD, validate_json};

    #[test]
    fn payload_at_limit_is_accepted() {
        let body = format!("\"{}\"", "a".repeat(MAX_PAYLOAD - 2));
        assert_eq!(body.len(), MAX_PAYLOAD);
        assert!(validate_json(&body, MAX_PAYLOAD).is_ok());
    }

    #[test]
    fn payload_above_limit_is_rejected() {
        let body = format!("\"{}\"", "a".repeat(MAX_PAYLOAD - 1));
        assert_eq!(body.len(), MAX_PAYLOAD + 1);
        assert!(validate_json(&body, MAX_PAYLOAD).is_err());
    }

    #[test]
    fn invalid_json_is_rejected() {
        assert!(validate_json("{\"unclosed\":", MAX_PAYLOAD).is_err());
    }
}
