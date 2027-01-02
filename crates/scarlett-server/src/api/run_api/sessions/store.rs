use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::broadcast;

use super::{ListOrder, ProjectedSession, RunDirectory, RunSessionMetadata, Scope, SessionEvent, Ulid};

mod memory;
mod pg;
#[cfg(test)]
mod tests;

pub use memory::MemorySessionStore;
pub use pg::PgSessionStore;

pub const LEASE_STALE: Duration = Duration::from_secs(30);
const LEASE_STALE_MS: i64 = 30_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LeaseFencing {
    pub fencing: u64,
}

impl LeaseFencing {
    pub fn new(fencing: u64) -> Self {
        Self { fencing }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeaseClaim {
    Granted(LeaseFencing),
    Held(Ulid),
}

#[derive(Clone, Debug, PartialEq)]
pub struct PendingControllerEvent {
    pub seq: u64,
    pub event: serde_json::Value,
}

const MAX_CONTROLLER_EVENTS: usize = 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct ControllerReplay {
    pub pending: Vec<PendingControllerEvent>,
    pub terminal: bool,
}

const TERMINAL_EVENTS: [&str; 3] = [
    "run.session.turn.succeeded",
    "run.session.turn.failed",
    "run.session.turn.interrupted",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreError {
    Persistence(String),
    InvalidEvent(String),
    SequenceExhausted,
    LeaseLost,
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Persistence(message) | Self::InvalidEvent(message) => {
                formatter.write_str(message)
            }
            Self::SequenceExhausted => formatter.write_str("session event sequence exhausted"),
            Self::LeaseLost => formatter.write_str("session turn lease lost"),
        }
    }
}

impl std::error::Error for StoreError {}

#[derive(Clone, Debug)]
pub struct LiveEvent {
    pub scope: Scope,
    pub event: SessionEvent,
}

#[async_trait]
pub trait SessionStore: Send + Sync {
    async fn append(
        &self,
        scope: &Scope,
        run_id: &Ulid,
        session_id: &Ulid,
        event: &str,
        properties: serde_json::Value,
        ts: jiff::Timestamp,
    ) -> Result<SessionEvent, StoreError>;
    async fn list_from(
        &self,
        scope: &Scope,
        session_id: &Ulid,
        since_seq: u32,
        limit: usize,
    ) -> Result<Vec<SessionEvent>, StoreError>;
    async fn project(
        &self,
        scope: &Scope,
        session_id: &Ulid,
    ) -> Result<Option<ProjectedSession>, StoreError>;
    async fn project_run_page(
        &self,
        scope: &Scope,
        run_id: &Ulid,
        order: ListOrder,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<RunSessionMetadata>, StoreError>;
    async fn last_seq(&self, scope: &Scope, session_id: &Ulid) -> Result<Option<u32>, StoreError>;
    async fn owner(&self, scope: &Scope, session_id: &Ulid) -> Result<Option<Ulid>, StoreError>;
    async fn claim_lease(
        &self,
        _scope: &Scope,
        _session_id: &Ulid,
        _turn_id: &Ulid,
        _owner: &str,
    ) -> Result<LeaseClaim, StoreError> {
        Ok(LeaseClaim::Granted(LeaseFencing::new(1)))
    }
    async fn heartbeat_lease(
        &self,
        _scope: &Scope,
        _session_id: &Ulid,
        _turn_id: &Ulid,
        _owner: &str,
        _fencing: LeaseFencing,
    ) -> Result<bool, StoreError> {
        Ok(true)
    }
    async fn release_lease(
        &self,
        _scope: &Scope,
        _session_id: &Ulid,
        _turn_id: &Ulid,
        _owner: &str,
        _fencing: LeaseFencing,
    ) -> Result<(), StoreError> {
        Ok(())
    }
    async fn append_fenced(
        &self,
        scope: &Scope,
        run_id: &Ulid,
        session_id: &Ulid,
        event: &str,
        properties: serde_json::Value,
        ts: jiff::Timestamp,
        _turn_id: &Ulid,
        _owner: &str,
        _fencing: LeaseFencing,
    ) -> Result<SessionEvent, StoreError> {
        self.append(scope, run_id, session_id, event, properties, ts)
            .await
    }
    async fn recover_unfinished(&self) -> Result<usize, StoreError> {
        Ok(0)
    }
    async fn persist_controller_event(
        &self,
        _scope: &Scope,
        _session_id: &Ulid,
        _turn_id: &Ulid,
        _owner: &str,
        _fencing: LeaseFencing,
        _event: &serde_json::Value,
        _terminal: bool,
    ) -> Result<u64, StoreError> {
        Err(StoreError::Persistence(
            "controller event journal is unavailable".to_owned(),
        ))
    }
    async fn controller_replay(
        &self,
        _scope: &Scope,
        _session_id: &Ulid,
        _turn_id: &Ulid,
    ) -> Result<ControllerReplay, StoreError> {
        Ok(ControllerReplay {
            pending: Vec::new(),
            terminal: false,
        })
    }
    async fn ack_fenced_controller(
        &self,
        _scope: &Scope,
        _session_id: &Ulid,
        _turn_id: &Ulid,
        _owner: &str,
        _fencing: LeaseFencing,
        _controller_seq: u64,
    ) -> Result<(), StoreError> {
        Err(StoreError::Persistence(
            "controller event acknowledgement is unavailable".to_owned(),
        ))
    }
    async fn append_fenced_controller(
        &self,
        scope: &Scope,
        run_id: &Ulid,
        session_id: &Ulid,
        event: &str,
        properties: serde_json::Value,
        ts: jiff::Timestamp,
        turn_id: &Ulid,
        owner: &str,
        fencing: LeaseFencing,
        controller_seq: Option<u64>,
    ) -> Result<SessionEvent, StoreError> {
        if controller_seq.is_some() {
            return Err(StoreError::Persistence(
                "controller event acknowledgement is unavailable".to_owned(),
            ));
        }
        self.append_fenced(
            scope, run_id, session_id, event, properties, ts, turn_id, owner, fencing,
        )
        .await
    }
    async fn prune_controller_events(
        &self,
        _scope: &Scope,
        _session_id: &Ulid,
        _turn_id: &Ulid,
    ) -> Result<(), StoreError> {
        Ok(())
    }
    fn subscribe(&self) -> broadcast::Receiver<LiveEvent>;
}

pub struct StaticRuns {
    pub runs: HashMap<(Arc<str>, Arc<str>, String), bool>,
}

#[async_trait]
impl RunDirectory for StaticRuns {
    async fn contains(&self, scope: &Scope, run_id: &Ulid) -> Result<bool, StoreError> {
        Ok(self
            .runs
            .get(&(
                scope.org_id.clone(),
                scope.project_id.clone(),
                run_id.to_string(),
            ))
            .copied()
            .unwrap_or(false))
    }
}
