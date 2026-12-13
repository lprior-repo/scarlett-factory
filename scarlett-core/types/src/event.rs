//! Station events (SPEC-003, SPEC-009).

use std::str::FromStr;

use strum::{Display, EnumString, IntoStaticStr};

use crate::{BeadId, EvidenceLevel, FailureClass, Station, Tier};

/// Why an event kind could not be built from its parts.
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

/// The bare kind codes, without the failure class a `fail` carries.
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

/// What happened at a station. Only `Fail` carries a failure class.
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

    /// The wire code of this kind.
    pub fn code(&self) -> &'static str {
        self.bare().into()
    }

    /// The failure class, present only for `Fail`.
    pub fn cause(&self) -> Option<FailureClass> {
        match self {
            EventKind::Fail { cause } => Some(*cause),
            _ => None,
        }
    }

    /// Build a kind from its stored kind code and optional cause code.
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

/// What an attempt cost.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Cost {
    pub gpu_s: f32,
    pub tokens: i32,
    pub usd: f32,
}

/// An event not yet stored.
///
/// `attempt` is the number of the try at that station, starting at 1. Each
/// new `start` at a station is a new attempt, so one attempt has at most one
/// event of each kind.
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
    /// The idempotency key `bead:station:kind:attempt`.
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

/// A stored event.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub id: i64,
    pub body: NewEvent,
}
