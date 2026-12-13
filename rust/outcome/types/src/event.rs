use std::str::FromStr;

use strum::{Display, EnumString, IntoStaticStr};

use crate::{BeadId, EvidenceLevel, FailureClass, Station, Tier};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CodeError {
    #[error("unknown event kind {0:?}")]
    UnknownKind(String),
    #[error("unknown failure class {0:?}")]
    UnknownCause(String),
    #[error("a fail event needs a failure class")]
    FailWithoutCause,
    #[error("a {kind} event cannot carry a failure class; only fail can")]
    CauseWithoutFail { kind: String },
}

#[derive(Clone, Copy, Display, EnumString, IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
enum KindCode {
    Enter,
    Start,
    Wait,
    Done,
    Fail,
    Escalate,
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventKind {
    Enter,
    Start,
    Wait,
    Done,
    Fail { cause: FailureClass },
    Escalate,
    Cancel,
}

impl EventKind {
    fn bare(&self) -> KindCode {
        match self {
            EventKind::Enter => KindCode::Enter,
            EventKind::Start => KindCode::Start,
            EventKind::Wait => KindCode::Wait,
            EventKind::Done => KindCode::Done,
            EventKind::Fail { .. } => KindCode::Fail,
            EventKind::Escalate => KindCode::Escalate,
            EventKind::Cancel => KindCode::Cancel,
        }
    }

    pub fn code(&self) -> &'static str {
        self.bare().into()
    }

    pub fn cause(&self) -> Option<FailureClass> {
        match self {
            EventKind::Fail { cause } => Some(*cause),
            _ => None,
        }
    }

    pub fn from_parts(kind: &str, cause: Option<&str>) -> Result<EventKind, CodeError> {
        let code = KindCode::from_str(kind).map_err(|_| CodeError::UnknownKind(kind.to_owned()))?;
        let cause = cause
            .map(|c| FailureClass::from_str(c).map_err(|_| CodeError::UnknownCause(c.to_owned())))
            .transpose()?;
        match (code, cause) {
            (KindCode::Fail, Some(cause)) => Ok(EventKind::Fail { cause }),
            (KindCode::Fail, None) => Err(CodeError::FailWithoutCause),
            (_, Some(_)) => Err(CodeError::CauseWithoutFail {
                kind: kind.to_owned(),
            }),
            (KindCode::Enter, None) => Ok(EventKind::Enter),
            (KindCode::Start, None) => Ok(EventKind::Start),
            (KindCode::Wait, None) => Ok(EventKind::Wait),
            (KindCode::Done, None) => Ok(EventKind::Done),
            (KindCode::Escalate, None) => Ok(EventKind::Escalate),
            (KindCode::Cancel, None) => Ok(EventKind::Cancel),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Cost {
    pub gpu_s: f32,
    pub tokens: i32,
    pub usd: f32,
}

#[derive(Debug, Clone, PartialEq, bon::Builder)]
pub struct NewEvent {
    pub bead_id: BeadId,
    pub at: jiff::Timestamp,
    pub station: Station,
    pub kind: EventKind,
    #[builder(default = 1)]
    pub attempt: u32,
    pub tier: Option<Tier>,
    pub lane: Option<String>,
    pub model: Option<String>,
    pub evidence: Option<EvidenceLevel>,
    #[builder(default = false)]
    pub near_miss: bool,
    #[builder(default)]
    pub cost: Cost,
    #[builder(default = serde_json::Value::Null)]
    pub detail: serde_json::Value,
}

impl NewEvent {
    pub fn idem_key(&self) -> String {
        format!(
            "{}:{}:{}:{}",
            self.bead_id,
            self.station,
            self.kind.code(),
            self.attempt
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub id: i64,
    pub body: NewEvent,
}
