use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::json;
use tokio::sync::broadcast;

use super::{RunDirectory, Scope, SessionEvent, Ulid};

pub const LEASE_STALE: Duration = Duration::from_secs(30);
const LEASE_STALE_MS: i64 = 30_000;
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
    async fn claim_lease(
        &self,
        _scope: &Scope,
        _session_id: &Ulid,
        _turn_id: &Ulid,
        _owner: &str,
    ) -> Result<bool, StoreError> {
        Ok(true)
    }
    async fn heartbeat_lease(
        &self,
        _scope: &Scope,
        _session_id: &Ulid,
        _turn_id: &Ulid,
        _owner: &str,
    ) -> Result<(), StoreError> {
        Ok(())
    }
    async fn release_lease(
        &self,
        _scope: &Scope,
        _session_id: &Ulid,
        _turn_id: &Ulid,
        _owner: &str,
    ) -> Result<(), StoreError> {
        Ok(())
    }
    async fn recover_unfinished(&self) -> Result<usize, StoreError> {
        Ok(0)
    }
    fn subscribe(&self) -> broadcast::Receiver<LiveEvent>;
}

#[derive(Clone)]
struct MemoryLease {
    turn_id: Ulid,
    owner: String,
    heartbeat: Instant,
}

pub struct MemorySessionStore {
    events: Mutex<HashMap<(Arc<str>, Arc<str>, String), Vec<SessionEvent>>>,
    leases: Mutex<HashMap<(Arc<str>, Arc<str>, String), MemoryLease>>,
    live: broadcast::Sender<LiveEvent>,
}

impl MemorySessionStore {
    pub fn new() -> Arc<Self> {
        let (live, _) = broadcast::channel(1024);
        Arc::new(Self {
            events: Mutex::new(HashMap::new()),
            leases: Mutex::new(HashMap::new()),
            live,
        })
    }

    fn lock_events(
        &self,
    ) -> Result<
        std::sync::MutexGuard<'_, HashMap<(Arc<str>, Arc<str>, String), Vec<SessionEvent>>>,
        StoreError,
    > {
        self.events
            .lock()
            .map_err(|_| StoreError::Persistence("session store lock poisoned".to_owned()))
    }

    fn lock_leases(
        &self,
    ) -> Result<
        std::sync::MutexGuard<'_, HashMap<(Arc<str>, Arc<str>, String), MemoryLease>>,
        StoreError,
    > {
        self.leases
            .lock()
            .map_err(|_| StoreError::Persistence("session lease lock poisoned".to_owned()))
    }

    fn key(scope: &Scope, session_id: &Ulid) -> (Arc<str>, Arc<str>, String) {
        (
            scope.org_id.clone(),
            scope.project_id.clone(),
            session_id.to_string(),
        )
    }

    #[cfg(test)]
    pub fn expire_leases_for_test(&self) {
        if let Ok(mut leases) = self.leases.lock() {
            for lease in leases.values_mut() {
                lease.heartbeat = Instant::now() - LEASE_STALE - Duration::from_secs(1);
            }
        }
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
        let events = self.lock_events()?;
        Ok(events
            .get(&Self::key(scope, session_id))
            .and_then(|events| events.first())
            .map(|event| event.run_id.clone()))
    }

    async fn claim_lease(
        &self,
        scope: &Scope,
        session_id: &Ulid,
        turn_id: &Ulid,
        owner: &str,
    ) -> Result<bool, StoreError> {
        let mut leases = self.lock_leases()?;
        let key = Self::key(scope, session_id);
        if let Some(current) = leases.get(&key)
            && current.owner != owner
            && current.heartbeat.elapsed() < LEASE_STALE
        {
            return Ok(false);
        }
        leases.insert(
            key,
            MemoryLease {
                turn_id: turn_id.clone(),
                owner: owner.to_owned(),
                heartbeat: Instant::now(),
            },
        );
        Ok(true)
    }

    async fn heartbeat_lease(
        &self,
        scope: &Scope,
        session_id: &Ulid,
        turn_id: &Ulid,
        owner: &str,
    ) -> Result<(), StoreError> {
        let mut leases = self.lock_leases()?;
        if let Some(current) = leases.get_mut(&Self::key(scope, session_id))
            && current.turn_id == *turn_id
            && current.owner == owner
        {
            current.heartbeat = Instant::now();
        }
        Ok(())
    }

    async fn release_lease(
        &self,
        scope: &Scope,
        session_id: &Ulid,
        turn_id: &Ulid,
        owner: &str,
    ) -> Result<(), StoreError> {
        let mut leases = self.lock_leases()?;
        let key = Self::key(scope, session_id);
        if leases
            .get(&key)
            .is_some_and(|current| current.turn_id == *turn_id && current.owner == owner)
        {
            leases.remove(&key);
        }
        Ok(())
    }

    async fn recover_unfinished(&self) -> Result<usize, StoreError> {
        let mut events = self.lock_events()?;
        let leases = self.lock_leases()?;
        let mut recovered = Vec::new();
        for (key, session) in events.iter_mut() {
            let live = leases
                .get(key)
                .is_some_and(|lease| lease.heartbeat.elapsed() < LEASE_STALE);
            if live {
                continue;
            }
            let turns = session
                .iter()
                .filter(|event| is_unfinished(session, event))
                .filter_map(SessionEvent::turn_id)
                .collect::<Vec<_>>();
            for turn_id in turns {
                let start = session
                    .iter()
                    .find(|event| {
                        event.event == "run.session.turn.started"
                            && event.turn_id().as_ref() == Some(&turn_id)
                    })
                    .cloned();
                let Some(start) = start else {
                    continue;
                };
                let seq = session
                    .last()
                    .map_or(0, |event| event.seq)
                    .checked_add(1)
                    .ok_or(StoreError::SequenceExhausted)?;
                let event = SessionEvent {
                    seq,
                    session_id: start.session_id.clone(),
                    run_id: start.run_id.clone(),
                    ts: jiff::Timestamp::now(),
                    event: "run.session.turn.interrupted".to_owned(),
                    properties: json!({
                        "turn_id": turn_id,
                        "error": "Interrupted.",
                        "recovered": true
                    }),
                };
                session.push(event.clone());
                recovered.push(LiveEvent {
                    scope: Scope::new(key.0.clone(), key.1.clone()),
                    event,
                });
            }
        }
        drop(leases);
        drop(events);
        for live in &recovered {
            let _ = self.live.send(live.clone());
        }
        Ok(recovered.len())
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
        let last = sqlx::query_scalar::<_, Option<i64>>("SELECT MAX(seq) FROM scarlett_api_sessions WHERE org_id=$1 AND project_id=$2 AND session_id=$3")
            .bind(scope.org_id.as_ref()).bind(scope.project_id.as_ref()).bind(session_id.as_str())
            .fetch_one(&mut *transaction).await.map_err(store_error)?.unwrap_or(0);
        let seq = u32::try_from(last)
            .ok()
            .and_then(|seq| seq.checked_add(1))
            .ok_or(StoreError::SequenceExhausted)?;
        let turn_id = properties
            .get("turn_id")
            .and_then(serde_json::Value::as_str);
        sqlx::query("INSERT INTO scarlett_api_sessions (org_id,project_id,session_id,seq,run_id,turn_id,event_name,recorded_at_ms,properties_json) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)")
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
        let rows = sqlx::query_as::<_, EventRow>("SELECT session_id,seq,run_id,recorded_at_ms,event_name,properties_json FROM scarlett_api_sessions WHERE org_id=$1 AND project_id=$2 AND session_id=$3 AND seq>=$4 ORDER BY seq LIMIT $5")
            .bind(scope.org_id.as_ref()).bind(scope.project_id.as_ref()).bind(session_id.as_str()).bind(i64::from(since_seq)).bind(limit)
            .fetch_all(&self.pool).await.map_err(store_error)?;
        rows.into_iter().map(|row| row.event()).collect()
    }

    async fn list_for_run(
        &self,
        scope: &Scope,
        run_id: &Ulid,
    ) -> Result<Vec<SessionEvent>, StoreError> {
        let rows = sqlx::query_as::<_, EventRow>("SELECT session_id,seq,run_id,recorded_at_ms,event_name,properties_json FROM scarlett_api_sessions WHERE org_id=$1 AND project_id=$2 AND run_id=$3 ORDER BY session_id,seq")
            .bind(scope.org_id.as_ref()).bind(scope.project_id.as_ref()).bind(run_id.as_str())
            .fetch_all(&self.pool).await.map_err(store_error)?;
        rows.into_iter().map(|row| row.event()).collect()
    }

    async fn last_seq(&self, scope: &Scope, session_id: &Ulid) -> Result<Option<u32>, StoreError> {
        let last = sqlx::query_scalar::<_, Option<i64>>("SELECT MAX(seq) FROM scarlett_api_sessions WHERE org_id=$1 AND project_id=$2 AND session_id=$3")
            .bind(scope.org_id.as_ref()).bind(scope.project_id.as_ref()).bind(session_id.as_str())
            .fetch_one(&self.pool).await.map_err(store_error)?;
        last.map(|seq| {
            u32::try_from(seq)
                .map_err(|_| StoreError::InvalidEvent(format!("stored session sequence {seq}")))
        })
        .transpose()
    }

    async fn owner(&self, scope: &Scope, session_id: &Ulid) -> Result<Option<Ulid>, StoreError> {
        let run_id = sqlx::query_scalar::<_, Option<String>>("SELECT run_id FROM scarlett_api_sessions WHERE org_id=$1 AND project_id=$2 AND session_id=$3 AND seq=1")
            .bind(scope.org_id.as_ref()).bind(scope.project_id.as_ref()).bind(session_id.as_str())
            .fetch_optional(&self.pool).await.map_err(store_error)?.flatten();
        run_id
            .map(|id| {
                id.parse()
                    .map_err(|_| StoreError::InvalidEvent("stored session run id".to_owned()))
            })
            .transpose()
    }

    async fn claim_lease(
        &self,
        scope: &Scope,
        session_id: &Ulid,
        turn_id: &Ulid,
        owner: &str,
    ) -> Result<bool, StoreError> {
        let now = jiff::Timestamp::now().as_millisecond();
        let claimed = sqlx::query_scalar::<_, String>(
            "INSERT INTO scarlett_api_session_turn_leases \
             (org_id,project_id,session_id,turn_id,owner,heartbeat_at) \
             VALUES ($1,$2,$3,$4,$5,$6) \
             ON CONFLICT (org_id,project_id,session_id) DO UPDATE SET \
               turn_id=EXCLUDED.turn_id, owner=EXCLUDED.owner, heartbeat_at=EXCLUDED.heartbeat_at \
             WHERE scarlett_api_session_turn_leases.owner=EXCLUDED.owner \
                OR scarlett_api_session_turn_leases.heartbeat_at < EXCLUDED.heartbeat_at - $7 \
             RETURNING turn_id",
        )
        .bind(scope.org_id.as_ref())
        .bind(scope.project_id.as_ref())
        .bind(session_id.as_str())
        .bind(turn_id.as_str())
        .bind(owner)
        .bind(now)
        .bind(LEASE_STALE_MS)
        .fetch_optional(&self.pool)
        .await
        .map_err(store_error)?;
        Ok(claimed.is_some())
    }

    async fn heartbeat_lease(
        &self,
        scope: &Scope,
        session_id: &Ulid,
        turn_id: &Ulid,
        owner: &str,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "UPDATE scarlett_api_session_turn_leases SET heartbeat_at=$6 \
             WHERE org_id=$1 AND project_id=$2 AND session_id=$3 AND turn_id=$4 AND owner=$5",
        )
        .bind(scope.org_id.as_ref())
        .bind(scope.project_id.as_ref())
        .bind(session_id.as_str())
        .bind(turn_id.as_str())
        .bind(owner)
        .bind(jiff::Timestamp::now().as_millisecond())
        .execute(&self.pool)
        .await
        .map_err(store_error)?;
        Ok(())
    }

    async fn release_lease(
        &self,
        scope: &Scope,
        session_id: &Ulid,
        turn_id: &Ulid,
        owner: &str,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "DELETE FROM scarlett_api_session_turn_leases \
             WHERE org_id=$1 AND project_id=$2 AND session_id=$3 AND turn_id=$4 AND owner=$5",
        )
        .bind(scope.org_id.as_ref())
        .bind(scope.project_id.as_ref())
        .bind(session_id.as_str())
        .bind(turn_id.as_str())
        .bind(owner)
        .execute(&self.pool)
        .await
        .map_err(store_error)?;
        Ok(())
    }

    async fn recover_unfinished(&self) -> Result<usize, StoreError> {
        let candidates = sqlx::query_as::<_, (String, String, String, String, String)>(
            "SELECT DISTINCT s.org_id,s.project_id,s.session_id,s.turn_id,s.run_id \
             FROM scarlett_api_sessions s \
             WHERE s.event_name='run.session.turn.started' AND s.turn_id IS NOT NULL \
             AND NOT EXISTS (SELECT 1 FROM scarlett_api_sessions t \
               WHERE t.org_id=s.org_id AND t.project_id=s.project_id \
                 AND t.session_id=s.session_id AND t.turn_id=s.turn_id \
                 AND t.event_name IN ('run.session.turn.succeeded','run.session.turn.failed','run.session.turn.interrupted'))",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(store_error)?;
        let mut recovered = 0;
        for (org, project, session, turn, run) in candidates {
            if self
                .recover_session(&org, &project, &session, &turn, &run)
                .await?
            {
                recovered += 1;
            }
        }
        Ok(recovered)
    }

    fn subscribe(&self) -> broadcast::Receiver<LiveEvent> {
        self.live.subscribe()
    }
}

impl PgSessionStore {
    async fn recover_session(
        &self,
        org: &str,
        project: &str,
        session: &str,
        turn: &str,
        run: &str,
    ) -> Result<bool, StoreError> {
        let mut transaction = self.pool.begin().await.map_err(store_error)?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!("{org}:{project}:{session}"))
            .execute(&mut *transaction)
            .await
            .map_err(store_error)?;
        let unfinished = sqlx::query_scalar::<_, String>(
            "SELECT s.run_id FROM scarlett_api_sessions s \
             WHERE s.org_id=$1 AND s.project_id=$2 AND s.session_id=$3 AND s.turn_id=$4 \
               AND s.event_name='run.session.turn.started' \
             AND NOT EXISTS (SELECT 1 FROM scarlett_api_sessions t \
               WHERE t.org_id=s.org_id AND t.project_id=s.project_id \
                 AND t.session_id=s.session_id AND t.turn_id=s.turn_id \
                 AND t.event_name IN ('run.session.turn.succeeded','run.session.turn.failed','run.session.turn.interrupted')) \
             LIMIT 1",
        )
        .bind(org)
        .bind(project)
        .bind(session)
        .bind(turn)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(store_error)?;
        if unfinished.is_none() {
            return Ok(false);
        }
        let heartbeat = sqlx::query_scalar::<_, i64>(
            "SELECT heartbeat_at FROM scarlett_api_session_turn_leases \
             WHERE org_id=$1 AND project_id=$2 AND session_id=$3",
        )
        .bind(org)
        .bind(project)
        .bind(session)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(store_error)?;
        let now = jiff::Timestamp::now().as_millisecond();
        if heartbeat.is_some_and(|beat| now - beat < LEASE_STALE_MS) {
            return Ok(false);
        }
        let seq = sqlx::query_scalar::<_, i64>(
            "SELECT COALESCE(MAX(seq),0)+1 FROM scarlett_api_sessions \
             WHERE org_id=$1 AND project_id=$2 AND session_id=$3",
        )
        .bind(org)
        .bind(project)
        .bind(session)
        .fetch_one(&mut *transaction)
        .await
        .map_err(store_error)?;
        let seq = u32::try_from(seq).map_err(|_| StoreError::SequenceExhausted)?;
        let properties = json!({"turn_id": turn, "error": "Interrupted.", "recovered": true});
        sqlx::query(
            "INSERT INTO scarlett_api_sessions \
             (org_id,project_id,session_id,seq,run_id,turn_id,event_name,recorded_at_ms,properties_json) \
             VALUES ($1,$2,$3,$4,$5,$6,'run.session.turn.interrupted',$7,$8)",
        )
        .bind(org)
        .bind(project)
        .bind(session)
        .bind(i64::from(seq))
        .bind(run)
        .bind(turn)
        .bind(now)
        .bind(&properties)
        .execute(&mut *transaction)
        .await
        .map_err(store_error)?;
        sqlx::query(
            "DELETE FROM scarlett_api_session_turn_leases \
             WHERE org_id=$1 AND project_id=$2 AND session_id=$3",
        )
        .bind(org)
        .bind(project)
        .bind(session)
        .execute(&mut *transaction)
        .await
        .map_err(store_error)?;
        transaction.commit().await.map_err(store_error)?;
        let event = SessionEvent {
            seq,
            session_id: session
                .parse()
                .map_err(|_| StoreError::InvalidEvent("stored session id".to_owned()))?,
            run_id: run
                .parse()
                .map_err(|_| StoreError::InvalidEvent("stored session run id".to_owned()))?,
            ts: jiff::Timestamp::now(),
            event: "run.session.turn.interrupted".to_owned(),
            properties,
        };
        let _ = self.live.send(LiveEvent {
            scope: Scope::new(org, project),
            event,
        });
        Ok(true)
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

fn is_unfinished(session: &[SessionEvent], start: &SessionEvent) -> bool {
    start.event == "run.session.turn.started"
        && !session.iter().any(|other| {
            other.turn_id() == start.turn_id() && TERMINAL_EVENTS.contains(&other.event.as_str())
        })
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
