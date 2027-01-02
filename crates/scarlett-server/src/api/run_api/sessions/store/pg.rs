use std::sync::Arc;

use async_trait::async_trait;
use serde_json::json;
use tokio::sync::broadcast;

use super::super::{ListOrder, ProjectedSession, RunSessionMetadata, Scope, SessionEvent, Ulid, project_session};
use super::super::types::apply_lifecycle;
use super::{
    ControllerReplay, LEASE_STALE_MS, LeaseClaim, LeaseFencing, LiveEvent, MAX_CONTROLLER_EVENTS,
    PendingControllerEvent, SessionStore, StoreError,
};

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
            ts: persisted_timestamp(ts.as_millisecond())?,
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
        let limit = match i64::try_from(limit) {
            Ok(limit) => limit,
            Err(_) => i64::MAX,
        };
        let rows = sqlx::query_as::<_, EventRow>("SELECT session_id,seq,run_id,recorded_at_ms,event_name,properties_json FROM scarlett_api_sessions WHERE org_id=$1 AND project_id=$2 AND session_id=$3 AND seq>=$4 ORDER BY seq LIMIT $5")
            .bind(scope.org_id.as_ref()).bind(scope.project_id.as_ref()).bind(session_id.as_str()).bind(i64::from(since_seq)).bind(limit)
            .fetch_all(&self.pool).await.map_err(store_error)?;
        rows.into_iter().map(|row| row.event()).collect()
    }

    async fn project(
        &self,
        scope: &Scope,
        session_id: &Ulid,
    ) -> Result<Option<ProjectedSession>, StoreError> {
        let rows = sqlx::query_as::<_, ProjectionRow>(&format!(
            "SELECT {PROJECTION_COLUMNS} FROM scarlett_api_sessions c {LATEST_EVENT} {LATEST_LIFECYCLE} \
             WHERE c.org_id=$1 AND c.project_id=$2 AND c.session_id=$3 AND c.seq=1 \
               AND c.event_name='run.session.created'"
        ))
        .bind(scope.org_id.as_ref())
        .bind(scope.project_id.as_ref())
        .bind(session_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(store_error)?;
        rows.map(ProjectionRow::project).transpose()
    }

    async fn project_run_page(
        &self,
        scope: &Scope,
        run_id: &Ulid,
        order: ListOrder,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<RunSessionMetadata>, StoreError> {
        let order = match order {
            ListOrder::UpdatedDesc => "last.recorded_at_ms DESC,c.recorded_at_ms DESC,c.session_id DESC",
            ListOrder::CreatedDesc => "c.recorded_at_ms DESC,c.session_id DESC",
        };
        let rows = sqlx::query_as::<_, ProjectionRow>(&format!(
            "SELECT {PROJECTION_COLUMNS} FROM ( \
               SELECT c.*,last.recorded_at_ms AS latest_at,last.seq AS latest_seq \
               FROM scarlett_api_sessions c {LATEST_EVENT} \
               WHERE c.org_id=$1 AND c.project_id=$2 AND c.run_id=$3 AND c.seq=1 \
                 AND c.event_name='run.session.created' \
               ORDER BY {order} LIMIT $4 OFFSET $5 \
             ) c CROSS JOIN LATERAL (SELECT c.latest_at AS recorded_at_ms,c.latest_seq AS seq) last \
             {LATEST_LIFECYCLE} ORDER BY {order}"
        ))
        .bind(scope.org_id.as_ref())
        .bind(scope.project_id.as_ref())
        .bind(run_id.as_str())
        .bind(i64::from(limit))
        .bind(i64::from(offset))
        .fetch_all(&self.pool)
        .await
        .map_err(store_error)?;
        rows.into_iter().map(|row| Ok(row.project()?.record)).collect()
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
        let run_id = sqlx::query_scalar::<_, Option<String>>("SELECT run_id FROM scarlett_api_sessions WHERE org_id=$1 AND project_id=$2 AND session_id=$3 AND seq=1 AND event_name='run.session.created'")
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
    ) -> Result<LeaseClaim, StoreError> {
        let mut transaction = self.pool.begin().await.map_err(store_error)?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!(
                "{}:{}:{}",
                scope.org_id, scope.project_id, session_id
            ))
            .execute(&mut *transaction)
            .await
            .map_err(store_error)?;
        let now = jiff::Timestamp::now().as_millisecond();
        let current = sqlx::query_scalar::<_, (String, i64, i64)>(
            "SELECT turn_id,fencing,heartbeat_at FROM scarlett_api_session_turn_leases \
             WHERE org_id=$1 AND project_id=$2 AND session_id=$3",
        )
        .bind(scope.org_id.as_ref())
        .bind(scope.project_id.as_ref())
        .bind(session_id.as_str())
        .fetch_optional(&mut *transaction)
        .await
        .map_err(store_error)?;
        if let Some((held_turn, _, heartbeat)) = current.as_ref()
            && now - heartbeat < LEASE_STALE_MS
        {
            let held_turn = held_turn
                .parse()
                .map_err(|_| StoreError::InvalidEvent("stored lease turn id".to_owned()))?;
            return Ok(LeaseClaim::Held(held_turn));
        }
        let fencing = current.map_or(1, |(_, fencing, _)| fencing.saturating_add(1));
        sqlx::query(
            "INSERT INTO scarlett_api_session_turn_leases \
             (org_id,project_id,session_id,turn_id,owner,fencing,heartbeat_at) \
             VALUES ($1,$2,$3,$4,$5,$6,$7) \
             ON CONFLICT (org_id,project_id,session_id) DO UPDATE SET \
               turn_id=EXCLUDED.turn_id, owner=EXCLUDED.owner, fencing=EXCLUDED.fencing, heartbeat_at=EXCLUDED.heartbeat_at",
        )
        .bind(scope.org_id.as_ref())
        .bind(scope.project_id.as_ref())
        .bind(session_id.as_str())
        .bind(turn_id.as_str())
        .bind(owner)
        .bind(fencing)
        .bind(now)
        .execute(&mut *transaction)
        .await
        .map_err(store_error)?;
        transaction.commit().await.map_err(store_error)?;
        Ok(LeaseClaim::Granted(LeaseFencing::new(fencing as u64)))
    }

    async fn heartbeat_lease(
        &self,
        scope: &Scope,
        session_id: &Ulid,
        turn_id: &Ulid,
        owner: &str,
        fencing: LeaseFencing,
    ) -> Result<bool, StoreError> {
        let rows = sqlx::query(
            "UPDATE scarlett_api_session_turn_leases SET heartbeat_at=$6 \
             WHERE org_id=$1 AND project_id=$2 AND session_id=$3 AND turn_id=$4 AND owner=$5 AND fencing=$7",
        )
        .bind(scope.org_id.as_ref())
        .bind(scope.project_id.as_ref())
        .bind(session_id.as_str())
        .bind(turn_id.as_str())
        .bind(owner)
        .bind(jiff::Timestamp::now().as_millisecond())
        .bind(fencing.fencing as i64)
        .execute(&self.pool)
        .await
        .map_err(store_error)?;
        Ok(rows.rows_affected() == 1)
    }

    async fn release_lease(
        &self,
        scope: &Scope,
        session_id: &Ulid,
        turn_id: &Ulid,
        owner: &str,
        fencing: LeaseFencing,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "DELETE FROM scarlett_api_session_turn_leases \
             WHERE org_id=$1 AND project_id=$2 AND session_id=$3 AND turn_id=$4 AND owner=$5 AND fencing=$6",
        )
        .bind(scope.org_id.as_ref())
        .bind(scope.project_id.as_ref())
        .bind(session_id.as_str())
        .bind(turn_id.as_str())
        .bind(owner)
        .bind(fencing.fencing as i64)
        .execute(&self.pool)
        .await
        .map_err(store_error)?;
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
        turn_id: &Ulid,
        owner: &str,
        fencing: LeaseFencing,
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
        let rows = sqlx::query(
            "UPDATE scarlett_api_session_turn_leases SET heartbeat_at=$6 \
             WHERE org_id=$1 AND project_id=$2 AND session_id=$3 AND turn_id=$4 AND owner=$5 AND fencing=$7",
        )
        .bind(scope.org_id.as_ref())
        .bind(scope.project_id.as_ref())
        .bind(session_id.as_str())
        .bind(turn_id.as_str())
        .bind(owner)
        .bind(ts.as_millisecond())
        .bind(fencing.fencing as i64)
        .execute(&mut *transaction)
        .await
        .map_err(store_error)?;
        if rows.rows_affected() != 1 {
            return Err(StoreError::LeaseLost);
        }
        let last = sqlx::query_scalar::<_, Option<i64>>("SELECT MAX(seq) FROM scarlett_api_sessions WHERE org_id=$1 AND project_id=$2 AND session_id=$3")
            .bind(scope.org_id.as_ref()).bind(scope.project_id.as_ref()).bind(session_id.as_str())
            .fetch_one(&mut *transaction).await.map_err(store_error)?.unwrap_or(0);
        let seq = u32::try_from(last)
            .ok()
            .and_then(|seq| seq.checked_add(1))
            .ok_or(StoreError::SequenceExhausted)?;
        let event_turn_id = properties
            .get("turn_id")
            .and_then(serde_json::Value::as_str);
        sqlx::query("INSERT INTO scarlett_api_sessions (org_id,project_id,session_id,seq,run_id,turn_id,event_name,recorded_at_ms,properties_json) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)")
            .bind(scope.org_id.as_ref()).bind(scope.project_id.as_ref()).bind(session_id.as_str()).bind(i64::from(seq)).bind(run_id.as_str()).bind(event_turn_id).bind(event).bind(ts.as_millisecond()).bind(&properties)
            .execute(&mut *transaction).await.map_err(store_error)?;
        transaction.commit().await.map_err(store_error)?;
        let event = SessionEvent {
            seq,
            session_id: session_id.clone(),
            run_id: run_id.clone(),
            ts: persisted_timestamp(ts.as_millisecond())?,
            event: event.to_owned(),
            properties,
        };
        let _ = self.live.send(LiveEvent {
            scope: scope.clone(),
            event: event.clone(),
        });
        Ok(event)
    }

    async fn persist_controller_event(
        &self,
        scope: &Scope,
        session_id: &Ulid,
        turn_id: &Ulid,
        owner: &str,
        fencing: LeaseFencing,
        event: &serde_json::Value,
        terminal: bool,
    ) -> Result<u64, StoreError> {
        let mut transaction = self.pool.begin().await.map_err(store_error)?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!(
                "{}:{}:{}",
                scope.org_id, scope.project_id, session_id
            ))
            .execute(&mut *transaction)
            .await
            .map_err(store_error)?;
        let now = jiff::Timestamp::now().as_millisecond();
        let rows = sqlx::query(
            "UPDATE scarlett_api_session_turn_leases SET heartbeat_at=$6 \
             WHERE org_id=$1 AND project_id=$2 AND session_id=$3 AND turn_id=$4 AND owner=$5 AND fencing=$7",
        )
        .bind(scope.org_id.as_ref())
        .bind(scope.project_id.as_ref())
        .bind(session_id.as_str())
        .bind(turn_id.as_str())
        .bind(owner)
        .bind(now)
        .bind(i64::try_from(fencing.fencing).map_err(|_| StoreError::SequenceExhausted)?)
        .execute(&mut *transaction)
        .await
        .map_err(store_error)?;
        if rows.rows_affected() != 1 {
            return Err(StoreError::LeaseLost);
        }
        sqlx::query(
            "INSERT INTO scarlett_api_session_turn_event_retention \
             (org_id,project_id,session_id,turn_id,next_seq,terminal_seq,acknowledged_seq) \
             VALUES ($1,$2,$3,$4,1,NULL,0) ON CONFLICT DO NOTHING",
        )
        .bind(scope.org_id.as_ref())
        .bind(scope.project_id.as_ref())
        .bind(session_id.as_str())
        .bind(turn_id.as_str())
        .execute(&mut *transaction)
        .await
        .map_err(store_error)?;
        let retention = sqlx::query_as::<_, (i64, Option<i64>)>(
            "SELECT next_seq,terminal_seq FROM scarlett_api_session_turn_event_retention \
             WHERE org_id=$1 AND project_id=$2 AND session_id=$3 AND turn_id=$4 FOR UPDATE",
        )
        .bind(scope.org_id.as_ref())
        .bind(scope.project_id.as_ref())
        .bind(session_id.as_str())
        .bind(turn_id.as_str())
        .fetch_one(&mut *transaction)
        .await
        .map_err(store_error)?;
        if retention.1.is_some() {
            return Err(StoreError::InvalidEvent(
                "controller journal is already terminal".to_owned(),
            ));
        }
        let pending = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM scarlett_api_session_turn_event_outbox \
             WHERE org_id=$1 AND project_id=$2 AND session_id=$3 AND turn_id=$4",
        )
        .bind(scope.org_id.as_ref())
        .bind(scope.project_id.as_ref())
        .bind(session_id.as_str())
        .bind(turn_id.as_str())
        .fetch_one(&mut *transaction)
        .await
        .map_err(store_error)?;
        if pending
            >= i64::try_from(MAX_CONTROLLER_EVENTS).map_err(|_| StoreError::SequenceExhausted)?
        {
            return Err(StoreError::Persistence(
                "controller event journal capacity exhausted".to_owned(),
            ));
        }
        let seq = u64::try_from(retention.0).map_err(|_| StoreError::SequenceExhausted)?;
        sqlx::query(
            "INSERT INTO scarlett_api_session_turn_event_outbox \
             (org_id,project_id,session_id,turn_id,event_seq,event) VALUES ($1,$2,$3,$4,$5,$6)",
        )
        .bind(scope.org_id.as_ref())
        .bind(scope.project_id.as_ref())
        .bind(session_id.as_str())
        .bind(turn_id.as_str())
        .bind(i64::try_from(seq).map_err(|_| StoreError::SequenceExhausted)?)
        .bind(event)
        .execute(&mut *transaction)
        .await
        .map_err(store_error)?;
        sqlx::query(
            "UPDATE scarlett_api_session_turn_event_retention SET next_seq=$5,terminal_seq=$6 \
             WHERE org_id=$1 AND project_id=$2 AND session_id=$3 AND turn_id=$4",
        )
        .bind(scope.org_id.as_ref())
        .bind(scope.project_id.as_ref())
        .bind(session_id.as_str())
        .bind(turn_id.as_str())
        .bind(
            i64::try_from(seq.checked_add(1).ok_or(StoreError::SequenceExhausted)?)
                .map_err(|_| StoreError::SequenceExhausted)?,
        )
        .bind(terminal.then(|| i64::try_from(seq).ok()).flatten())
        .execute(&mut *transaction)
        .await
        .map_err(store_error)?;
        transaction.commit().await.map_err(store_error)?;
        Ok(seq)
    }

    async fn controller_replay(
        &self,
        scope: &Scope,
        session_id: &Ulid,
        turn_id: &Ulid,
    ) -> Result<ControllerReplay, StoreError> {
        let rows = sqlx::query_as::<_, (i64, serde_json::Value)>(
            "SELECT event_seq,event FROM scarlett_api_session_turn_event_outbox \
             WHERE org_id=$1 AND project_id=$2 AND session_id=$3 AND turn_id=$4 ORDER BY event_seq",
        )
        .bind(scope.org_id.as_ref())
        .bind(scope.project_id.as_ref())
        .bind(session_id.as_str())
        .bind(turn_id.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(store_error)?;
        let pending = rows
            .into_iter()
            .map(|(seq, event)| {
                Ok(PendingControllerEvent {
                    seq: u64::try_from(seq).map_err(|_| StoreError::SequenceExhausted)?,
                    event,
                })
            })
            .collect::<Result<Vec<_>, StoreError>>()?;
        let terminal = sqlx::query_scalar::<_, Option<i64>>(
            "SELECT terminal_seq FROM scarlett_api_session_turn_event_retention \
             WHERE org_id=$1 AND project_id=$2 AND session_id=$3 AND turn_id=$4",
        )
        .bind(scope.org_id.as_ref())
        .bind(scope.project_id.as_ref())
        .bind(session_id.as_str())
        .bind(turn_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(store_error)?
        .flatten()
        .is_some();
        Ok(ControllerReplay { pending, terminal })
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
        let Some(controller_seq) = controller_seq else {
            return self
                .append_fenced(
                    scope, run_id, session_id, event, properties, ts, turn_id, owner, fencing,
                )
                .await;
        };
        let mut transaction = self.pool.begin().await.map_err(store_error)?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!(
                "{}:{}:{}",
                scope.org_id, scope.project_id, session_id
            ))
            .execute(&mut *transaction)
            .await
            .map_err(store_error)?;
        let rows = sqlx::query(
            "UPDATE scarlett_api_session_turn_leases SET heartbeat_at=$6 \
             WHERE org_id=$1 AND project_id=$2 AND session_id=$3 AND turn_id=$4 AND owner=$5 AND fencing=$7",
        )
        .bind(scope.org_id.as_ref())
        .bind(scope.project_id.as_ref())
        .bind(session_id.as_str())
        .bind(turn_id.as_str())
        .bind(owner)
        .bind(ts.as_millisecond())
        .bind(i64::try_from(fencing.fencing).map_err(|_| StoreError::SequenceExhausted)?)
        .execute(&mut *transaction)
        .await
        .map_err(store_error)?;
        if rows.rows_affected() != 1 {
            return Err(StoreError::LeaseLost);
        }
        let journal_seq =
            i64::try_from(controller_seq).map_err(|_| StoreError::SequenceExhausted)?;
        let captured = sqlx::query_scalar::<_, serde_json::Value>(
            "SELECT event FROM scarlett_api_session_turn_event_outbox \
             WHERE org_id=$1 AND project_id=$2 AND session_id=$3 AND turn_id=$4 AND event_seq=$5 FOR UPDATE",
        )
        .bind(scope.org_id.as_ref())
        .bind(scope.project_id.as_ref())
        .bind(session_id.as_str())
        .bind(turn_id.as_str())
        .bind(journal_seq)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(store_error)?;
        let first = sqlx::query_scalar::<_, Option<i64>>(
            "SELECT MIN(event_seq) FROM scarlett_api_session_turn_event_outbox \
             WHERE org_id=$1 AND project_id=$2 AND session_id=$3 AND turn_id=$4",
        )
        .bind(scope.org_id.as_ref())
        .bind(scope.project_id.as_ref())
        .bind(session_id.as_str())
        .bind(turn_id.as_str())
        .fetch_one(&mut *transaction)
        .await
        .map_err(store_error)?;
        if captured.is_none() || first != Some(journal_seq) {
            return Err(StoreError::InvalidEvent(
                "controller events must be committed in journal order".to_owned(),
            ));
        }
        let last = sqlx::query_scalar::<_, Option<i64>>("SELECT MAX(seq) FROM scarlett_api_sessions WHERE org_id=$1 AND project_id=$2 AND session_id=$3")
            .bind(scope.org_id.as_ref()).bind(scope.project_id.as_ref()).bind(session_id.as_str())
            .fetch_one(&mut *transaction).await.map_err(store_error)?.unwrap_or(0);
        let seq = u32::try_from(last)
            .ok()
            .and_then(|seq| seq.checked_add(1))
            .ok_or(StoreError::SequenceExhausted)?;
        let event_turn_id = properties
            .get("turn_id")
            .and_then(serde_json::Value::as_str);
        sqlx::query("INSERT INTO scarlett_api_sessions (org_id,project_id,session_id,seq,run_id,turn_id,event_name,recorded_at_ms,properties_json) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)")
            .bind(scope.org_id.as_ref()).bind(scope.project_id.as_ref()).bind(session_id.as_str()).bind(i64::from(seq)).bind(run_id.as_str()).bind(event_turn_id).bind(event).bind(ts.as_millisecond()).bind(&properties)
            .execute(&mut *transaction).await.map_err(store_error)?;
        sqlx::query(
            "DELETE FROM scarlett_api_session_turn_event_outbox \
             WHERE org_id=$1 AND project_id=$2 AND session_id=$3 AND turn_id=$4 AND event_seq=$5",
        )
        .bind(scope.org_id.as_ref())
        .bind(scope.project_id.as_ref())
        .bind(session_id.as_str())
        .bind(turn_id.as_str())
        .bind(i64::try_from(controller_seq).map_err(|_| StoreError::SequenceExhausted)?)
        .execute(&mut *transaction)
        .await
        .map_err(store_error)?;
        sqlx::query(
            "UPDATE scarlett_api_session_turn_event_retention SET acknowledged_seq=GREATEST(acknowledged_seq,$5) \
             WHERE org_id=$1 AND project_id=$2 AND session_id=$3 AND turn_id=$4",
        )
        .bind(scope.org_id.as_ref())
        .bind(scope.project_id.as_ref())
        .bind(session_id.as_str())
        .bind(turn_id.as_str())
        .bind(i64::try_from(controller_seq).map_err(|_| StoreError::SequenceExhausted)?)
        .execute(&mut *transaction)
        .await
        .map_err(store_error)?;
        transaction.commit().await.map_err(store_error)?;
        let event = SessionEvent {
            seq,
            session_id: session_id.clone(),
            run_id: run_id.clone(),
            ts: persisted_timestamp(ts.as_millisecond())?,
            event: event.to_owned(),
            properties,
        };
        let _ = self.live.send(LiveEvent {
            scope: scope.clone(),
            event: event.clone(),
        });
        Ok(event)
    }

    async fn ack_fenced_controller(
        &self,
        scope: &Scope,
        session_id: &Ulid,
        turn_id: &Ulid,
        owner: &str,
        fencing: LeaseFencing,
        controller_seq: u64,
    ) -> Result<(), StoreError> {
        let mut transaction = self.pool.begin().await.map_err(store_error)?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!(
                "{}:{}:{}",
                scope.org_id, scope.project_id, session_id
            ))
            .execute(&mut *transaction)
            .await
            .map_err(store_error)?;
        let rows = sqlx::query(
            "UPDATE scarlett_api_session_turn_leases SET heartbeat_at=$6 \
             WHERE org_id=$1 AND project_id=$2 AND session_id=$3 AND turn_id=$4 AND owner=$5 AND fencing=$7",
        )
        .bind(scope.org_id.as_ref())
        .bind(scope.project_id.as_ref())
        .bind(session_id.as_str())
        .bind(turn_id.as_str())
        .bind(owner)
        .bind(jiff::Timestamp::now().as_millisecond())
        .bind(i64::try_from(fencing.fencing).map_err(|_| StoreError::SequenceExhausted)?)
        .execute(&mut *transaction)
        .await
        .map_err(store_error)?;
        if rows.rows_affected() != 1 {
            return Err(StoreError::LeaseLost);
        }
        let deleted = sqlx::query(
            "DELETE FROM scarlett_api_session_turn_event_outbox \
             WHERE org_id=$1 AND project_id=$2 AND session_id=$3 AND turn_id=$4 AND event_seq=$5 \
               AND event_seq=(SELECT MIN(event_seq) FROM scarlett_api_session_turn_event_outbox \
                 WHERE org_id=$1 AND project_id=$2 AND session_id=$3 AND turn_id=$4)",
        )
        .bind(scope.org_id.as_ref())
        .bind(scope.project_id.as_ref())
        .bind(session_id.as_str())
        .bind(turn_id.as_str())
        .bind(i64::try_from(controller_seq).map_err(|_| StoreError::SequenceExhausted)?)
        .execute(&mut *transaction)
        .await
        .map_err(store_error)?;
        if deleted.rows_affected() != 1 {
            return Err(StoreError::InvalidEvent(
                "controller events must be committed in journal order".to_owned(),
            ));
        }
        sqlx::query(
            "UPDATE scarlett_api_session_turn_event_retention SET acknowledged_seq=GREATEST(acknowledged_seq,$5) \
             WHERE org_id=$1 AND project_id=$2 AND session_id=$3 AND turn_id=$4",
        )
        .bind(scope.org_id.as_ref())
        .bind(scope.project_id.as_ref())
        .bind(session_id.as_str())
        .bind(turn_id.as_str())
        .bind(i64::try_from(controller_seq).map_err(|_| StoreError::SequenceExhausted)?)
        .execute(&mut *transaction)
        .await
        .map_err(store_error)?;
        transaction.commit().await.map_err(store_error)?;
        Ok(())
    }

    async fn prune_controller_events(
        &self,
        scope: &Scope,
        session_id: &Ulid,
        turn_id: &Ulid,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "DELETE FROM scarlett_api_session_turn_event_retention r \
             WHERE r.org_id=$1 AND r.project_id=$2 AND r.session_id=$3 AND r.turn_id=$4 \
               AND r.terminal_seq IS NOT NULL \
               AND NOT EXISTS (SELECT 1 FROM scarlett_api_session_turn_event_outbox o \
                 WHERE o.org_id=r.org_id AND o.project_id=r.project_id \
                   AND o.session_id=r.session_id AND o.turn_id=r.turn_id)",
        )
        .bind(scope.org_id.as_ref())
        .bind(scope.project_id.as_ref())
        .bind(session_id.as_str())
        .bind(turn_id.as_str())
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
        let lease = sqlx::query_as::<_, (String, String, i64, i64)>(
            "SELECT turn_id,owner,fencing,heartbeat_at FROM scarlett_api_session_turn_leases \
             WHERE org_id=$1 AND project_id=$2 AND session_id=$3",
        )
        .bind(org)
        .bind(project)
        .bind(session)
        .fetch_optional(&mut *transaction)
        .await
        .map_err(store_error)?;
        let now = jiff::Timestamp::now().as_millisecond();
        if lease
            .as_ref()
            .is_some_and(|(_, _, _, heartbeat)| now - heartbeat < LEASE_STALE_MS)
        {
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
        for table in [
            "scarlett_api_session_turn_event_outbox",
            "scarlett_api_session_turn_event_retention",
        ] {
            sqlx::query(&format!(
                "DELETE FROM {table} WHERE org_id=$1 AND project_id=$2 AND session_id=$3 AND turn_id=$4"
            ))
            .bind(org)
            .bind(project)
            .bind(session)
            .bind(turn)
            .execute(&mut *transaction)
            .await
            .map_err(store_error)?;
        }
        if let Some((lease_turn, lease_owner, lease_fencing, lease_heartbeat)) = lease {
            sqlx::query(
                "DELETE FROM scarlett_api_session_turn_leases \
                 WHERE org_id=$1 AND project_id=$2 AND session_id=$3 \
                   AND turn_id=$4 AND owner=$5 AND fencing=$6 AND heartbeat_at=$7",
            )
            .bind(org)
            .bind(project)
            .bind(session)
            .bind(&lease_turn)
            .bind(&lease_owner)
            .bind(lease_fencing)
            .bind(lease_heartbeat)
            .execute(&mut *transaction)
            .await
            .map_err(store_error)?;
        }
        transaction.commit().await.map_err(store_error)?;
        let event = SessionEvent {
            seq,
            session_id: session
                .parse()
                .map_err(|_| StoreError::InvalidEvent("stored session id".to_owned()))?,
            run_id: run
                .parse()
                .map_err(|_| StoreError::InvalidEvent("stored session run id".to_owned()))?,
            ts: persisted_timestamp(now)?,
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

const PROJECTION_COLUMNS: &str = "c.session_id,c.run_id,c.recorded_at_ms AS created_at, \
    c.properties_json AS created_properties,last.seq AS last_seq,last.recorded_at_ms AS updated_at, \
    lifecycle.event_name AS lifecycle_name,lifecycle.recorded_at_ms AS lifecycle_at, \
    lifecycle.properties_json AS lifecycle_properties";
const LATEST_EVENT: &str = "CROSS JOIN LATERAL (SELECT s.seq,s.recorded_at_ms \
    FROM scarlett_api_sessions s WHERE s.org_id=c.org_id AND s.project_id=c.project_id \
      AND s.session_id=c.session_id ORDER BY s.seq DESC LIMIT 1) last";
const LATEST_LIFECYCLE: &str = "LEFT JOIN LATERAL (SELECT s.event_name,s.recorded_at_ms, \
    s.properties_json FROM scarlett_api_sessions s WHERE s.org_id=c.org_id AND s.project_id=c.project_id \
      AND s.session_id=c.session_id AND s.event_name IN ('run.session.turn.started', \
      'run.session.turn.failed','run.session.turn.succeeded','run.session.turn.interrupted') \
    ORDER BY s.seq DESC LIMIT 1) lifecycle ON TRUE";

#[derive(sqlx::FromRow)]
struct ProjectionRow {
    session_id: String,
    run_id: String,
    created_at: i64,
    created_properties: serde_json::Value,
    last_seq: i64,
    updated_at: i64,
    lifecycle_name: Option<String>,
    lifecycle_at: Option<i64>,
    lifecycle_properties: Option<serde_json::Value>,
}

impl ProjectionRow {
    fn project(self) -> Result<ProjectedSession, StoreError> {
        let created = EventRow {
            session_id: self.session_id,
            run_id: self.run_id,
            seq: 1,
            recorded_at_ms: self.created_at,
            event_name: "run.session.created".to_owned(),
            properties_json: self.created_properties,
        }.event()?;
        let mut session = project_session(std::slice::from_ref(&created))
            .ok_or_else(|| StoreError::InvalidEvent("stored session creation".to_owned()))?;
        if let (Some(name), Some(at), Some(properties)) = (
            self.lifecycle_name, self.lifecycle_at, self.lifecycle_properties,
        ) {
            let at = jiff::Timestamp::from_millisecond(at)
                .map_err(|_| StoreError::InvalidEvent("stored turn timestamp".to_owned()))?;
            apply_lifecycle(&mut session.record, &name, at, &properties)
                .ok_or_else(|| StoreError::InvalidEvent("stored turn start".to_owned()))?;
        }
        session.last_seq = u32::try_from(self.last_seq).map_err(|_| StoreError::SequenceExhausted)?;
        session.record.updated_at = jiff::Timestamp::from_millisecond(self.updated_at)
            .map_err(|_| StoreError::InvalidEvent("stored session timestamp".to_owned()))?;
        Ok(session)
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
            ts: persisted_timestamp(self.recorded_at_ms)?,
            event: self.event_name,
            properties: self.properties_json,
        })
    }
}
fn persisted_timestamp(milliseconds: i64) -> Result<jiff::Timestamp, StoreError> {
    jiff::Timestamp::from_millisecond(milliseconds)
        .map_err(|_| StoreError::InvalidEvent("stored session timestamp".to_owned()))
}

fn store_error(error: sqlx::Error) -> StoreError {
    StoreError::Persistence(error.to_string())
}
