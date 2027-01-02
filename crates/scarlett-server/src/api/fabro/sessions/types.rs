use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct Ulid(String);

impl<'de> Deserialize<'de> for Ulid {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

impl Ulid {
    pub fn new() -> Self {
        Self(ulid::Ulid::new().to_string())
    }

    pub fn from_parts(timestamp_ms: u64, random: u128) -> Self {
        Self(ulid::Ulid::from_parts(timestamp_ms, random).to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for Ulid {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for Ulid {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for Ulid {
    type Err = ulid::DecodeError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let parsed = value.parse::<ulid::Ulid>()?;
        Ok(Self(parsed.to_string()))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scope {
    pub org_id: Arc<str>,
    pub project_id: Arc<str>,
    pub user_id: Arc<str>,
}

impl Scope {
    pub fn new(org_id: impl Into<Arc<str>>, project_id: impl Into<Arc<str>>) -> Self {
        Self::for_user(org_id, project_id, "local")
    }

    pub fn for_user(
        org_id: impl Into<Arc<str>>,
        project_id: impl Into<Arc<str>>,
        user_id: impl Into<Arc<str>>,
    ) -> Self {
        Self {
            org_id: org_id.into(),
            project_id: project_id.into(),
            user_id: user_id.into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    Idle,
    Running,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionTurn {
    pub id: Ulid,
    pub started_at: Timestamp,
    pub input: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RunSessionMetadata {
    pub id: Ulid,
    pub run_id: Ulid,
    pub title: Option<String>,
    pub status: SessionStatus,
    pub model: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub active_turn: Option<SessionTurn>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionDetail {
    #[serde(flatten)]
    pub record: RunSessionMetadata,
    pub last_seq: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionEvent {
    pub seq: u32,
    pub session_id: Ulid,
    pub run_id: Ulid,
    pub ts: Timestamp,
    pub event: String,
    pub properties: serde_json::Value,
}

impl SessionEvent {
    pub fn turn_id(&self) -> Option<Ulid> {
        self.properties.get("turn_id")?.as_str()?.parse().ok()
    }

    pub fn ends_turn(&self) -> bool {
        matches!(
            self.event.as_str(),
            "run.session.turn.succeeded"
                | "run.session.turn.failed"
                | "run.session.turn.interrupted"
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectedSession {
    pub record: RunSessionMetadata,
    pub last_seq: u32,
}

pub fn project_session(events: &[SessionEvent]) -> Option<ProjectedSession> {
    let first = events.first()?;
    if first.event != "run.session.created" || first.seq != 1 {
        return None;
    }
    let mut record = RunSessionMetadata {
        id: first.session_id.clone(),
        run_id: first.run_id.clone(),
        title: first
            .properties
            .get("title")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
        status: SessionStatus::Idle,
        model: first
            .properties
            .get("model")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
        provider: first
            .properties
            .get("provider")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned),
        active_turn: None,
        created_at: first.ts,
        updated_at: first.ts,
    };
    let mut last_seq = first.seq;
    for event in events
        .iter()
        .skip(1)
        .filter(|event| event.session_id == first.session_id)
    {
        last_seq = event.seq;
        record.updated_at = event.ts;
        match event.event.as_str() {
            "run.session.turn.started" => {
                record.status = SessionStatus::Running;
                record.active_turn = Some(SessionTurn {
                    id: event.turn_id()?,
                    started_at: event.ts,
                    input: event.properties.get("input")?.as_str()?.to_owned(),
                });
            }
            "run.session.turn.failed" => {
                record.status = SessionStatus::Failed;
                record.active_turn = None;
            }
            "run.session.turn.succeeded" | "run.session.turn.interrupted" => {
                record.status = SessionStatus::Idle;
                record.active_turn = None;
            }
            _ => {}
        }
    }
    Some(ProjectedSession { record, last_seq })
}

pub fn project_sessions(events: &[SessionEvent]) -> Vec<RunSessionMetadata> {
    let mut ids = events
        .iter()
        .map(|event| event.session_id.clone())
        .collect::<Vec<_>>();
    ids.sort();
    ids.dedup();
    ids.iter()
        .filter_map(|id| {
            let owned = events
                .iter()
                .filter(|event| &event.session_id == id)
                .cloned()
                .collect::<Vec<_>>();
            project_session(&owned).map(|session| session.record)
        })
        .collect()
}
