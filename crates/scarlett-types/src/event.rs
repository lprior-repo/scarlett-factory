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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BeadId, FailureClass, Station};

    fn sample(attempt: u32, station: Station, kind: EventKind) -> NewEvent {
        NewEvent {
            bead_id: BeadId::parse("bead-1").unwrap(),
            at: jiff::Timestamp::from_second(1_700_000_000).unwrap(),
            station,
            kind,
            attempt,
            tier: None,
            lane: None,
            model: None,
            evidence: None,
            near_miss: false,
            cost: Cost::default(),
            detail: serde_json::Value::Null,
        }
    }

    #[test]
    fn from_parts_accepts_bare_kinds() {
        for (text, code) in [
            ("enter", "enter"),
            ("start", "start"),
            ("wait", "wait"),
            ("done", "done"),
            ("escalate", "escalate"),
            ("cancel", "cancel"),
        ] {
            let kind = EventKind::from_parts(text, None).unwrap();
            assert_eq!(kind.code(), code);
            assert_eq!(kind.cause(), None);
        }
    }

    #[test]
    fn from_parts_fail_requires_cause() {
        let kind = EventKind::from_parts("fail", Some("flaky_test")).unwrap();
        assert_eq!(kind.code(), "fail");
        assert_eq!(kind.cause(), Some(FailureClass::FlakyTest));
        assert!(matches!(
            EventKind::from_parts("fail", None),
            Err(CodeError::FailWithoutCause)
        ));
    }

    #[test]
    fn from_parts_rejects_cause_on_non_fail() {
        assert!(matches!(
            EventKind::from_parts("done", Some("flaky_test")),
            Err(CodeError::CauseWithoutFail { kind }) if kind == "done"
        ));
    }

    #[test]
    fn from_parts_rejects_unknown_kind_and_cause() {
        assert!(matches!(
            EventKind::from_parts("explode", None),
            Err(CodeError::UnknownKind(k)) if k == "explode"
        ));
        assert!(matches!(
            EventKind::from_parts("fail", Some("not_a_class")),
            Err(CodeError::UnknownCause(c)) if c == "not_a_class"
        ));
    }

    #[test]
    fn idem_key_binds_bead_station_kind_attempt() {
        let base = sample(1, Station::Implement, EventKind::Start);
        let key = base.idem_key();
        assert_eq!(key, "bead-1:implement:start:1");

        let mut other = base.clone();
        other.attempt = 2;
        assert_ne!(other.idem_key(), key);

        let mut other = base.clone();
        other.station = Station::Gate;
        assert_ne!(other.idem_key(), key);

        let mut other = base.clone();
        other.kind = EventKind::Done;
        assert_ne!(other.idem_key(), key);

        let mut other = base.clone();
        other.bead_id = BeadId::parse("bead-2").unwrap();
        assert_ne!(other.idem_key(), key);
    }

    #[test]
    fn idem_key_ignores_timestamp_and_cost() {
        let base = sample(1, Station::Review, EventKind::Done);
        let mut other = base.clone();
        other.at = jiff::Timestamp::from_second(1_800_000_000).unwrap();
        other.cost = Cost {
            gpu_s: 9.0,
            tokens: 99,
            usd: 1.5,
        };
        other.near_miss = true;
        assert_eq!(other.idem_key(), base.idem_key());
    }

    #[test]
    fn event_kind_equality_includes_cause() {
        assert_eq!(
            EventKind::Fail {
                cause: FailureClass::FlakyTest
            },
            EventKind::Fail {
                cause: FailureClass::FlakyTest
            }
        );
        assert_ne!(
            EventKind::Fail {
                cause: FailureClass::FlakyTest
            },
            EventKind::Fail {
                cause: FailureClass::EnvFailure
            }
        );
        assert_ne!(
            EventKind::Fail {
                cause: FailureClass::FlakyTest
            },
            EventKind::Done
        );
    }
}
