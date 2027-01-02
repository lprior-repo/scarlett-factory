use crate::cadence::following_fire;
use crate::domain::*;
use crate::ports::*;
use crate::postgres::{
    PostgresStore, SCHEDULE_COLUMNS, TRIGGER_COLUMNS, internal, physical_id, schedule_row,
    trigger_row,
};

pub(crate) async fn enqueue_due_postgres(
    store: &PostgresStore,
    scope: &ProjectScope,
    now: i64,
    limit: u32,
) -> Result<usize, PortError> {
    let mut tx = store.pool.begin().await.map_err(internal)?;
    let rows = sqlx::query(&format!(
        "SELECT {SCHEDULE_COLUMNS} FROM public.scarlett_schedules WHERE org_id = $1 AND project_id = $2 AND owner_user_id IS NOT NULL AND status = 'active' AND next_fire_at <= $3 ORDER BY next_fire_at ASC, id ASC LIMIT $4 FOR UPDATE SKIP LOCKED"
    ))
    .bind(&scope.org)
    .bind(scope.project)
    .bind(now)
    .bind(i64::from(limit))
    .fetch_all(&mut *tx)
    .await
    .map_err(internal)?;
    let mut enqueued = 0;
    for row in &rows {
        let schedule = schedule_row(row)?;
        let fire = Fire {
            schedule_id: schedule.id.clone(),
            claim_id: occurrence_id(scope, &schedule.id, schedule.next_fire_at),
            scheduled_fire_at: schedule.next_fire_at,
            trigger_kind: TriggerKind::ScheduleFire,
        };
        let inserted = sqlx::query(
            "INSERT INTO public.scarlett_schedule_triggers (id, claim_id, schedule_id, org_id, project_id, run_id, scheduled_fire_at, actual_fire_at, outcome, error, trigger_kind, parent_trigger_id, metadata) VALUES ($1,$2,$3,$4,$5,NULL,$6,$7,'pending',NULL,'schedule-fire',NULL,NULL) ON CONFLICT (org_id, project_id, schedule_id, claim_id) DO NOTHING",
        )
        .bind(physical_id(scope, &fire.claim_id))
        .bind(&fire.claim_id)
        .bind(physical_id(scope, &schedule.id))
        .bind(&scope.org)
        .bind(scope.project)
        .bind(fire.scheduled_fire_at)
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(internal)?
        .rows_affected();
        let (next, completed) = following_fire(&schedule, now)
            .map_err(|error| PortError::Internal(error.to_string()))?;
        let next_fire_at = next.unwrap_or(schedule.next_fire_at);
        let status = if completed {
            Status::Completed
        } else {
            schedule.status
        };
        sqlx::query(
            "UPDATE public.scarlett_schedules SET next_fire_at = $4, status = $5, updated_at = $6, claim_id = NULL, claimed_at = NULL WHERE org_id = $1 AND project_id = $2 AND id = $3",
        )
        .bind(&scope.org)
        .bind(scope.project)
        .bind(physical_id(scope, &schedule.id))
        .bind(next_fire_at)
        .bind(status.as_str())
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
        enqueued += usize::try_from(inserted)
            .map_err(|error| PortError::Internal(format!("invalid enqueue count: {error}")))?;
    }
    tx.commit().await.map_err(internal)?;
    Ok(enqueued)
}

pub(crate) async fn enqueue_manual_postgres(
    store: &PostgresStore,
    scope: &ProjectScope,
    expected: &Schedule,
    fire: &Fire,
    trigger: &Trigger,
    _now: i64,
) -> Result<(), PortError> {
    let mut tx = store.pool.begin().await.map_err(internal)?;
    let locked = sqlx::query(&format!(
        "SELECT {SCHEDULE_COLUMNS} FROM public.scarlett_schedules WHERE org_id = $1 AND project_id = $2 AND id = $3 FOR UPDATE"
    ))
    .bind(&scope.org)
    .bind(scope.project)
    .bind(physical_id(scope, &expected.id))
    .fetch_optional(&mut *tx)
    .await
    .map_err(internal)?;
    let Some(row) = locked else {
        return Err(PortError::NotFound("Schedule not found".to_owned()));
    };
    let current = schedule_row(&row)?;
    if current.updated_at != expected.updated_at
        || current.next_fire_at != expected.next_fire_at
        || current.claim_id != expected.claim_id
        || current.claimed_at != expected.claimed_at
    {
        return Err(PortError::Conflict(
            "Schedule changed since it was read".to_owned(),
        ));
    }
    sqlx::query(
        "INSERT INTO public.scarlett_schedule_triggers (id, claim_id, schedule_id, org_id, project_id, run_id, scheduled_fire_at, actual_fire_at, outcome, error, trigger_kind, parent_trigger_id, metadata) VALUES ($1,$2,$3,$4,$5,NULL,$6,$7,'pending',NULL,$8,NULL,NULL) ON CONFLICT (org_id, project_id, schedule_id, claim_id) DO NOTHING",
    )
    .bind(physical_id(scope, &trigger.id))
    .bind(&fire.claim_id)
    .bind(physical_id(scope, &expected.id))
    .bind(&scope.org)
    .bind(scope.project)
    .bind(fire.scheduled_fire_at)
    .bind(trigger.actual_fire_at)
    .bind(fire.trigger_kind.as_str())
    .execute(&mut *tx)
    .await
    .map_err(internal)?;
    tx.commit().await.map_err(internal)?;
    Ok(())
}

pub(crate) async fn take_pending_postgres(
    store: &PostgresStore,
    scope: &ProjectScope,
    now: i64,
    claim_id: Option<&str>,
) -> Result<Option<PendingFire>, PortError> {
    let mut tx = store.pool.begin().await.map_err(internal)?;
    sqlx::query("WITH stale AS (SELECT t.id FROM public.scarlett_schedule_triggers AS t JOIN public.scarlett_schedules AS s ON s.org_id=t.org_id AND s.project_id=t.project_id AND s.id=t.schedule_id WHERE t.org_id=$1 AND t.project_id=$2 AND s.target->>'type' IN ('agent','heartbeat') AND t.outcome='running' AND t.actual_fire_at + $3 <= $4 AND ($5::text IS NULL OR t.claim_id=$5) ORDER BY t.actual_fire_at, t.id LIMIT 1 FOR UPDATE OF t SKIP LOCKED) UPDATE public.scarlett_schedule_triggers AS t SET outcome='failed', run_id=NULL, error='Scheduled agent worker stopped; provider outcome is unknown' FROM stale WHERE t.org_id=$1 AND t.project_id=$2 AND t.id=stale.id")
        .bind(&scope.org)
        .bind(scope.project)
        .bind(RECOVERY_LEASE_MS)
        .bind(now)
        .bind(claim_id)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
    let row = sqlx::query(&format!(
        "WITH candidate AS (SELECT t.id, t.schedule_id FROM public.scarlett_schedule_triggers t JOIN public.scarlett_schedules s ON s.org_id=t.org_id AND s.project_id=t.project_id AND s.id=t.schedule_id WHERE s.owner_user_id IS NOT NULL AND t.org_id = $1 AND t.project_id = $2 AND ($3::text IS NULL OR t.claim_id = $3) AND (t.outcome = 'pending' OR (t.outcome = 'running' AND t.actual_fire_at + $4 <= $5 AND s.target->>'type' = 'workflow')) ORDER BY t.actual_fire_at ASC, t.id ASC LIMIT 1 FOR UPDATE OF t SKIP LOCKED) UPDATE public.scarlett_schedule_triggers AS trigger SET outcome = 'running', actual_fire_at = $5 FROM candidate WHERE trigger.org_id = $1 AND trigger.project_id = $2 AND trigger.id = candidate.id AND trigger.schedule_id = candidate.schedule_id RETURNING trigger.id, trigger.claim_id, trigger.schedule_id, trigger.org_id, trigger.project_id, trigger.run_id, trigger.scheduled_fire_at, trigger.actual_fire_at, trigger.outcome, trigger.error, trigger.trigger_kind, trigger.parent_trigger_id, trigger.metadata"
    ))
    .bind(&scope.org)
    .bind(scope.project)
    .bind(claim_id)
    .bind(RECOVERY_LEASE_MS)
    .bind(now)
    .fetch_optional(&mut *tx)
    .await
    .map_err(internal)?;
    let Some(row) = row else {
        tx.commit().await.map_err(internal)?;
        return Ok(None);
    };
    let trigger = trigger_row(&row)?;
    let schedule = sqlx::query(&format!(
        "SELECT {SCHEDULE_COLUMNS} FROM public.scarlett_schedules WHERE org_id = $1 AND project_id = $2 AND id = $3"
    ))
    .bind(&scope.org)
    .bind(scope.project)
    .bind(physical_id(scope, &trigger.schedule_id))
    .fetch_optional(&mut *tx)
    .await
    .map_err(internal)?;
    let Some(schedule) = schedule else {
        return Err(PortError::NotFound("Schedule not found".to_owned()));
    };
    let schedule = schedule_row(&schedule)?;
    let fire = Fire {
        schedule_id: trigger.schedule_id.clone(),
        claim_id: trigger.claim_id.clone(),
        scheduled_fire_at: trigger.scheduled_fire_at,
        trigger_kind: trigger
            .trigger_kind
            .ok_or_else(|| PortError::Internal("pending trigger has no kind".to_owned()))?,
    };
    tx.commit().await.map_err(internal)?;
    Ok(Some(PendingFire {
        schedule,
        fire,
        trigger,
    }))
}

pub(crate) async fn renew_pending_postgres(
    store: &PostgresStore,
    scope: &ProjectScope,
    trigger: &Trigger,
    now: i64,
) -> Result<Option<Trigger>, PortError> {
    let row = sqlx::query(&format!(
        "UPDATE public.scarlett_schedule_triggers SET actual_fire_at = $6 WHERE org_id = $1 AND project_id = $2 AND schedule_id = $3 AND claim_id = $4 AND outcome = 'running' AND actual_fire_at = $5 RETURNING {TRIGGER_COLUMNS}"
    ))
    .bind(&scope.org)
    .bind(scope.project)
    .bind(physical_id(scope, &trigger.schedule_id))
    .bind(&trigger.claim_id)
    .bind(trigger.actual_fire_at)
    .bind(now)
    .fetch_optional(&store.pool)
    .await
    .map_err(internal)?;
    row.as_ref().map(trigger_row).transpose()
}

pub(crate) async fn finish_pending_postgres(
    store: &PostgresStore,
    scope: &ProjectScope,
    trigger: &Trigger,
    outcome: FireOutcome,
    now: i64,
) -> Result<bool, PortError> {
    let mut tx = store.pool.begin().await.map_err(internal)?;
    let updated = sqlx::query(
        "UPDATE public.scarlett_schedule_triggers SET outcome = $6, run_id = $7, error = $8, actual_fire_at = $9 WHERE org_id = $1 AND project_id = $2 AND schedule_id = $3 AND claim_id = $4 AND outcome = 'running' AND actual_fire_at = $5",
    )
    .bind(&scope.org)
    .bind(scope.project)
    .bind(physical_id(scope, &trigger.schedule_id))
    .bind(&trigger.claim_id)
    .bind(trigger.actual_fire_at)
    .bind(outcome.outcome.as_str())
    .bind(&outcome.run_id)
    .bind(&outcome.error)
    .bind(now)
    .execute(&mut *tx)
    .await
    .map_err(internal)?
    .rows_affected();
    if updated == 0 {
        tx.rollback().await.map_err(internal)?;
        return Ok(false);
    }
    if trigger.trigger_kind == Some(TriggerKind::ScheduleFire) {
        sqlx::query(
            "UPDATE public.scarlett_schedules SET last_fire_at = $4, last_run_id = $5, updated_at = $6, claim_id = NULL, claimed_at = NULL WHERE org_id = $1 AND project_id = $2 AND id = $3",
        )
        .bind(&scope.org)
        .bind(scope.project)
        .bind(physical_id(scope, &trigger.schedule_id))
        .bind(trigger.scheduled_fire_at)
        .bind(&outcome.run_id)
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
    }
    tx.commit().await.map_err(internal)?;
    Ok(true)
}
