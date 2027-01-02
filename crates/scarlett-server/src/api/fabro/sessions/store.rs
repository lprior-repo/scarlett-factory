use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio::sync::broadcast;

use super::{RunDirectory, Scope, SessionEvent, Ulid};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreError {
    Persistence(String),
    InvalidEvent(String),
    SequenceExhausted,
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Persistence(message) | Self::InvalidEvent(message) => {
                formatter.write_str(message)
            }
            Self::SequenceExhausted => formatter.write_str("session event sequence exhausted"),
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
    async fn list_for_run(
        &self,
        scope: &Scope,
        run_id: &Ulid,
    ) -> Result<Vec<SessionEvent>, StoreError>;
    async fn last_seq(&self, scope: &Scope, session_id: &Ulid) -> Result<Option<u32>, StoreError>;
    async fn owner(&self, scope: &Scope, session_id: &Ulid) -> Result<Option<Ulid>, StoreError>;
    fn subscribe(&self) -> broadcast::Receiver<LiveEvent>;
}

pub struct MemorySessionStore {
    events: Mutex<HashMap<(Arc<str>, Arc<str>, String), Vec<SessionEvent>>>,
    live: broadcast::Sender<LiveEvent>,
}

impl MemorySessionStore {
    pub fn new() -> Arc<Self> {
        let (live, _) = broadcast::channel(1024);
        Arc::new(Self {
            events: Mutex::new(HashMap::new()),
            live,
        })
    }

    fn key(scope: &Scope, session_id: &Ulid) -> (Arc<str>, Arc<str>, String) {
        (
            scope.org_id.clone(),
            scope.project_id.clone(),
            session_id.to_string(),
        )
    }
}

#[async_trait]
impl SessionStore for MemorySessionStore {
    async fn append(
        &self,
        scope: &Scope,
        run_id: &Ulid,
        session_id: &Ulid,
        event: &str,
        properties: serde_json::Value,
        ts: jiff::Timestamp,
    ) -> Result<SessionEvent, StoreError> {
        let key = Self::key(scope, session_id);
        let mut events = self
            .events
            .lock()
            .map_err(|_| StoreError::Persistence("session store lock poisoned".to_owned()))?;
        let session = events.entry(key).or_default();
        let seq = session
            .last()
            .map_or(0, |event| event.seq)
            .checked_add(1)
            .ok_or(StoreError::SequenceExhausted)?;
        let event = SessionEvent {
            seq,
            session_id: session_id.clone(),
            run_id: run_id.clone(),
            ts,
            event: event.to_owned(),
            properties,
        };
        session.push(event.clone());
        drop(events);
        let _ = self.live.send(LiveEvent {
            scope: scope.clone(),
            event: event.clone(),
        });
        Ok(event)
    }

    async fn list_from(
        &self,
        scope: &Scope,
        session_id: &Ulid,
        since_seq: u32,
        limit: usize,
    ) -> Result<Vec<SessionEvent>, StoreError> {
        let events = self
            .events
            .lock()
            .map_err(|_| StoreError::Persistence("session store lock poisoned".to_owned()))?;
        Ok(events
            .get(&Self::key(scope, session_id))
            .into_iter()
            .flatten()
            .filter(|event| event.seq >= since_seq)
            .take(limit)
            .cloned()
            .collect())
    }

    async fn list_for_run(
        &self,
        scope: &Scope,
        run_id: &Ulid,
    ) -> Result<Vec<SessionEvent>, StoreError> {
        let events = self
            .events
            .lock()
            .map_err(|_| StoreError::Persistence("session store lock poisoned".to_owned()))?;
        let mut result = events
            .iter()
            .filter(|((org, project, _), _)| org == &scope.org_id && project == &scope.project_id)
            .flat_map(|(_, events)| events.iter())
            .filter(|event| &event.run_id == run_id)
            .cloned()
            .collect::<Vec<_>>();
        result.sort_by(|left, right| {
            left.session_id
                .cmp(&right.session_id)
                .then(left.seq.cmp(&right.seq))
        });
        Ok(result)
    }

    async fn last_seq(&self, scope: &Scope, session_id: &Ulid) -> Result<Option<u32>, StoreError> {
        let events = self
            .events
            .lock()
            .map_err(|_| StoreError::Persistence("session store lock poisoned".to_owned()))?;
        Ok(events
            .get(&Self::key(scope, session_id))
            .and_then(|events| events.last())
            .map(|event| event.seq))
    }

    async fn owner(&self, scope: &Scope, session_id: &Ulid) -> Result<Option<Ulid>, StoreError> {
        let events = self
            .events
            .lock()
            .map_err(|_| StoreError::Persistence("session store lock poisoned".to_owned()))?;
        Ok(events
            .get(&Self::key(scope, session_id))
            .and_then(|events| events.first())
            .map(|event| event.run_id.clone()))
    }

    fn subscribe(&self) -> broadcast::Receiver<LiveEvent> {
        self.live.subscribe()
    }
}

pub struct PgSessionStore {
    pool: sqlx::PgPool,
    live: broadcast::Sender<LiveEvent>,
}

impl PgSessionStore {
    pub fn new(pool: sqlx::PgPool) -> Arc<Self> {
        let (live, _) = broadcast::channel(1024);
        Arc::new(Self { pool, live })
    }
}

#[async_trait]
impl SessionStore for PgSessionStore {
    async fn append(
        &self,
        scope: &Scope,
        run_id: &Ulid,
        session_id: &Ulid,
        event: &str,
        properties: serde_json::Value,
        ts: jiff::Timestamp,
    ) -> Result<SessionEvent, StoreError> {
        let mut transaction = self.pool.begin().await.map_err(store_error)?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!(
                "{}:{}:{}",
                scope.org_id, scope.project_id, session_id
            ))
            .execute(&mut *transaction)
            .await
            .map_err(store_error)?;
        let last = sqlx::query_scalar::<_, Option<i64>>("SELECT MAX(seq) FROM public.scarlett_api_sessions WHERE org_id=$1 AND project_id=$2 AND session_id=$3")
            .bind(scope.org_id.as_ref()).bind(scope.project_id.as_ref()).bind(session_id.as_str())
            .fetch_one(&mut *transaction).await.map_err(store_error)?.unwrap_or(0);
        let seq = u32::try_from(last)
            .ok()
            .and_then(|seq| seq.checked_add(1))
            .ok_or(StoreError::SequenceExhausted)?;
        let turn_id = properties
            .get("turn_id")
            .and_then(serde_json::Value::as_str);
        sqlx::query("INSERT INTO public.scarlett_api_sessions (org_id,project_id,session_id,seq,run_id,turn_id,event_name,recorded_at_ms,properties_json) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)")
            .bind(scope.org_id.as_ref()).bind(scope.project_id.as_ref()).bind(session_id.as_str()).bind(i64::from(seq)).bind(run_id.as_str()).bind(turn_id).bind(event).bind(ts.as_millisecond()).bind(&properties)
            .execute(&mut *transaction).await.map_err(store_error)?;
        transaction.commit().await.map_err(store_error)?;
        let event = SessionEvent {
            seq,
            session_id: session_id.clone(),
            run_id: run_id.clone(),
            ts,
            event: event.to_owned(),
            properties,
        };
        let _ = self.live.send(LiveEvent {
            scope: scope.clone(),
            event: event.clone(),
        });
        Ok(event)
    }

    async fn list_from(
        &self,
        scope: &Scope,
        session_id: &Ulid,
        since_seq: u32,
        limit: usize,
    ) -> Result<Vec<SessionEvent>, StoreError> {
        let limit = i64::try_from(limit)
            .map_err(|_| StoreError::Persistence("session event limit is too large".to_owned()))?;
        let rows = sqlx::query_as::<_, EventRow>("SELECT session_id,seq,run_id,recorded_at_ms,event_name,properties_json FROM public.scarlett_api_sessions WHERE org_id=$1 AND project_id=$2 AND session_id=$3 AND seq>=$4 ORDER BY seq LIMIT $5")
            .bind(scope.org_id.as_ref()).bind(scope.project_id.as_ref()).bind(session_id.as_str()).bind(i64::from(since_seq)).bind(limit)
            .fetch_all(&self.pool).await.map_err(store_error)?;
        rows.into_iter().map(|row| row.event()).collect()
    }

    async fn list_for_run(
        &self,
        scope: &Scope,
        run_id: &Ulid,
    ) -> Result<Vec<SessionEvent>, StoreError> {
        let rows = sqlx::query_as::<_, EventRow>("SELECT session_id,seq,run_id,recorded_at_ms,event_name,properties_json FROM public.scarlett_api_sessions WHERE org_id=$1 AND project_id=$2 AND run_id=$3 ORDER BY session_id,seq")
            .bind(scope.org_id.as_ref()).bind(scope.project_id.as_ref()).bind(run_id.as_str())
            .fetch_all(&self.pool).await.map_err(store_error)?;
        rows.into_iter().map(|row| row.event()).collect()
    }

    async fn last_seq(&self, scope: &Scope, session_id: &Ulid) -> Result<Option<u32>, StoreError> {
        let last = sqlx::query_scalar::<_, Option<i64>>("SELECT MAX(seq) FROM public.scarlett_api_sessions WHERE org_id=$1 AND project_id=$2 AND session_id=$3")
            .bind(scope.org_id.as_ref()).bind(scope.project_id.as_ref()).bind(session_id.as_str())
            .fetch_one(&self.pool).await.map_err(store_error)?;
        last.map(|seq| {
            u32::try_from(seq)
                .map_err(|_| StoreError::InvalidEvent(format!("stored session sequence {seq}")))
        })
        .transpose()
    }

    async fn owner(&self, scope: &Scope, session_id: &Ulid) -> Result<Option<Ulid>, StoreError> {
        let run_id = sqlx::query_scalar::<_, Option<String>>("SELECT run_id FROM public.scarlett_api_sessions WHERE org_id=$1 AND project_id=$2 AND session_id=$3 AND seq=1")
            .bind(scope.org_id.as_ref()).bind(scope.project_id.as_ref()).bind(session_id.as_str())
            .fetch_optional(&self.pool).await.map_err(store_error)?.flatten();
        run_id
            .map(|id| {
                id.parse()
                    .map_err(|_| StoreError::InvalidEvent("stored session run id".to_owned()))
            })
            .transpose()
    }

    fn subscribe(&self) -> broadcast::Receiver<LiveEvent> {
        self.live.subscribe()
    }
}

#[derive(sqlx::FromRow)]
struct EventRow {
    session_id: String,
    seq: i64,
    run_id: String,
    recorded_at_ms: i64,
    event_name: String,
    properties_json: serde_json::Value,
}

impl EventRow {
    fn event(self) -> Result<SessionEvent, StoreError> {
        Ok(SessionEvent {
            seq: u32::try_from(self.seq).map_err(|_| {
                StoreError::InvalidEvent(format!("stored session sequence {}", self.seq))
            })?,
            session_id: self
                .session_id
                .parse()
                .map_err(|_| StoreError::InvalidEvent("stored session id".to_owned()))?,
            run_id: self
                .run_id
                .parse()
                .map_err(|_| StoreError::InvalidEvent("stored session run id".to_owned()))?,
            ts: jiff::Timestamp::from_millisecond(self.recorded_at_ms)
                .map_err(|_| StoreError::InvalidEvent("stored session timestamp".to_owned()))?,
            event: self.event_name,
            properties: self.properties_json,
        })
    }
}

fn store_error(error: sqlx::Error) -> StoreError {
    StoreError::Persistence(error.to_string())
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
