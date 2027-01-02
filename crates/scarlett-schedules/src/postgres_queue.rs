use sqlx::{Postgres, QueryBuilder, PgConnection, Row, postgres::PgRow};
use uuid::Uuid;

use crate::cadence::following_fire;
use crate::domain::*;
use crate::ports::*;
use crate::postgres::{
    PostgresStore, SCHEDULE_COLUMNS, TRIGGER_COLUMNS, internal, physical_id, schedule_row,
    trigger_row,
};

pub(crate) const MAX_OUTSTANDING: i64 = 32;
pub(crate) const QUEUE_FULL: &str = "Scheduled agent queue is full";
const READ_COMMITTED: &str = "BEGIN ISOLATION LEVEL READ COMMITTED";
pub(crate) const LEASE_EXPIRED: &str = "Scheduled worker stopped; provider outcome is unknown";
pub(crate) const AGENT_LEASE_EXPIRED: &str = "Scheduled agent worker stopped; provider outcome is unknown";

pub(crate) fn scheduled_claim_id(generation: Uuid, slot: i64) -> String {
    format!("sched_{}_{slot}", generation.simple())
}


pub(crate) async fn authorized_trigger_history(
    store: &PostgresStore,
    scope: &ProjectScope,
    expected: &Schedule,
    filter: &TriggerFilter,
) -> Result<Vec<Trigger>, PortError> {
    let mut tx = store.pool.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY").await.map_err(internal)?;
    let id = physical_id(scope, &expected.id);
    let row = sqlx::query(&format!(
        "SELECT {SCHEDULE_COLUMNS}, generation FROM public.scarlett_schedules
         WHERE org_id=$1 AND project_id=$2 AND id=$3"
    ))
    .bind(&scope.org).bind(scope.project).bind(&id)
    .fetch_optional(&mut *tx).await.map_err(internal)?
    .ok_or_else(|| PortError::NotFound("Schedule not found".to_owned()))?;
    if schedule_row(&row)? != *expected {
        return Err(PortError::NotFound("Schedule not found".to_owned()));
    }
    let generation = row.try_get::<Uuid, _>("generation").map_err(internal)?;
    let triggers = trigger_history(&mut tx, scope, &id, Some(generation), filter).await?;
    tx.commit().await.map_err(internal)?;
    Ok(triggers)
}

pub(crate) async fn trigger_history(
    conn: &mut PgConnection,
    scope: &ProjectScope,
    id: &str,
    generation: Option<Uuid>,
    filter: &TriggerFilter,
) -> Result<Vec<Trigger>, PortError> {
    let mut query = QueryBuilder::<Postgres>::new("SELECT ");
    query
        .push(TRIGGER_COLUMNS)
        .push(" FROM public.scarlett_schedule_triggers t WHERE org_id = ")
        .push_bind(&scope.org);
    query
        .push(" AND project_id = ")
        .push_bind(scope.project)
        .push(" AND schedule_id = ")
        .push_bind(id);
    if let Some(generation) = generation {
        query.push(" AND schedule_generation = ").push_bind(generation);
    } else {
        query.push(" AND (SELECT s.generation IS NOT DISTINCT FROM t.schedule_generation FROM public.scarlett_schedules s WHERE s.id=t.schedule_id AND s.org_id=t.org_id AND s.project_id=t.project_id) IS DISTINCT FROM FALSE");
    }
    if let Some(from) = filter.from_actual_fire_at {
        query.push(" AND actual_fire_at >= ").push_bind(from);
    }
    if let Some(to) = filter.to_actual_fire_at {
        query.push(" AND actual_fire_at < ").push_bind(to);
    }
    query.push(" ORDER BY actual_fire_at DESC, id DESC");
    if let Some(limit) = filter.limit {
        query.push(" LIMIT ").push_bind(i64::from(limit));
    }
    let rows = query
        .build()
        .fetch_all(conn)
        .await
        .map_err(internal)?;
    rows.iter().map(trigger_row).collect()
}

pub(crate) async fn enqueue_due_postgres(
    store: &PostgresStore,
    scope: &ProjectScope,
    now: i64,
    limit: u32,
) -> Result<usize, PortError> {
    let mut tx = store.pool.begin_with(READ_COMMITTED).await.map_err(internal)?;
    let rows = sqlx::query(&format!(
        "SELECT {SCHEDULE_COLUMNS}, generation FROM public.scarlett_schedules
         WHERE org_id=$1 AND project_id=$2 AND owner_user_id IS NOT NULL
           AND status='active' AND next_fire_at <= $3
         ORDER BY next_fire_at, id LIMIT $4 FOR UPDATE SKIP LOCKED"
    ))
    .bind(&scope.org)
    .bind(scope.project)
    .bind(now)
    .bind(i64::from(limit.min(CLAIM_LIMIT)))
    .fetch_all(&mut *tx)
    .await
    .map_err(internal)?;
    let owners = rows.iter()
        .map(|row| row.try_get::<&str, _>("owner_user_id").map_err(internal))
        .collect::<Result<Vec<_>, _>>()?;
    lock_owners(&mut tx, &scope.org, &owners).await?;
    let mut enqueued = 0;
    for (row, owner) in rows.iter().zip(owners) {
        enqueued += usize::from(enqueue_due_row(&mut tx, scope, row, owner, now).await?);
    }
    tx.commit().await.map_err(internal)?;
    Ok(enqueued)
}

async fn enqueue_due_row(
    conn: &mut PgConnection,
    scope: &ProjectScope,
    row: &PgRow,
    owner: &str,
    now: i64,
) -> Result<bool, PortError> {
    let id: &str = row.try_get("id").map_err(internal)?;
    let generation: Uuid = row.try_get("generation").map_err(internal)?;
    let slot: i64 = row.try_get("next_fire_at").map_err(internal)?;
    let end_at: Option<i64> = row.try_get("end_at").map_err(internal)?;
    if end_at.is_some_and(|end| now > end) {
        advance_cursor(conn, id, None, false, now).await?;
        return Ok(false);
    }
    let (next, error) = match schedule_row(row) {
        Ok(schedule) => match following_fire(&schedule, now) {
            Ok((next, _)) => (next, None),
            Err(error) => (None, Some(format!("Invalid stored recurrence: {error}"))),
        },
        Err(error) => (None, Some(error.to_string())),
    };
    let error = if error.is_none() && !owner_has_capacity(conn, &scope.org, owner).await? {
        Some(QUEUE_FULL.to_owned())
    } else {
        error
    };
    let claim = scheduled_claim_id(generation, slot);
    let inserted = insert_trigger(conn, scope, &TriggerAdmission {
        id: &claim,
        claim: &claim,
        schedule_id: id,
        generation,
        owner,
        slot,
        now,
        kind: TriggerKind::ScheduleFire,
        error: error.as_deref(),
    }).await?;
    advance_cursor(conn, id, next, inserted && error.is_some(), now).await?;
    Ok(inserted && error.is_none())
}

async fn advance_cursor(
    conn: &mut PgConnection,
    id: &str,
    next: Option<i64>,
    failed: bool,
    now: i64,
) -> Result<(), PortError> {
    sqlx::query(
        "UPDATE public.scarlett_schedules
         SET next_fire_at=COALESCE($2,next_fire_at), status=CASE WHEN $2 IS NULL THEN 'completed' ELSE 'active' END,
             last_run_id=CASE WHEN $3 THEN NULL ELSE last_run_id END,
             last_fire_at=CASE WHEN $3 THEN next_fire_at ELSE last_fire_at END,
             updated_at=$4, claim_id=NULL, claimed_at=NULL WHERE id=$1",
    )
    .bind(id).bind(next).bind(failed).bind(now)
    .execute(conn).await.map_err(internal)?;
    Ok(())
}

async fn lock_owners(conn: &mut PgConnection, org: &str, owners: &[&str]) -> Result<(), PortError> {
    sqlx::query(
        "SELECT pg_advisory_xact_lock(key) FROM (
             SELECT DISTINCT hashtextextended('scarlett:schedule-owner:' || jsonb_build_array($1::text, owner)::text, 0) AS key
             FROM unnest($2::text[]) AS owners(owner) ORDER BY key
         ) AS ordered_owners",
    )
    .bind(org).bind(owners)
    .execute(conn).await.map_err(internal)?;
    Ok(())
}

async fn owner_has_capacity(conn: &mut PgConnection, org: &str, owner: &str) -> Result<bool, PortError> {
    sqlx::query_scalar(
        "SELECT count(*) < $3 FROM (
             SELECT 1 FROM public.scarlett_schedule_triggers WHERE org_id=$1 AND owner_user_id=$2
               AND outcome IN ('pending','running') LIMIT $3
         ) AS outstanding",
    )
    .bind(org).bind(owner).bind(MAX_OUTSTANDING)
    .fetch_one(conn).await.map_err(internal)
}

struct TriggerAdmission<'a> {
    id: &'a str,
    claim: &'a str,
    schedule_id: &'a str,
    generation: Uuid,
    owner: &'a str,
    slot: i64,
    now: i64,
    kind: TriggerKind,
    error: Option<&'a str>,
}

async fn insert_trigger(
    conn: &mut PgConnection,
    scope: &ProjectScope,
    entry: &TriggerAdmission<'_>,
) -> Result<bool, PortError> {
    let inserted = sqlx::query(
        "INSERT INTO public.scarlett_schedule_triggers
          (id,claim_id,schedule_id,org_id,project_id,scheduled_fire_at,actual_fire_at,outcome,error,trigger_kind,schedule_generation,owner_user_id)
         VALUES ($1,$2,$3,$4,$5,$6,$7,CASE WHEN $8::text IS NULL THEN 'pending' ELSE 'failed' END,$8,$9,$10,$11)
         ON CONFLICT (org_id,project_id,schedule_id,claim_id) DO NOTHING",
    )
    .bind(physical_id(scope, entry.id)).bind(entry.claim).bind(entry.schedule_id)
    .bind(&scope.org).bind(scope.project).bind(entry.slot).bind(entry.now)
    .bind(entry.error).bind(entry.kind.as_str()).bind(entry.generation).bind(entry.owner)
    .execute(conn).await.map_err(internal)?;
    Ok(inserted.rows_affected() != 0)
}

pub(crate) async fn enqueue_manual_postgres(
    store: &PostgresStore,
    scope: &ProjectScope,
    expected: &Schedule,
    fire: &Fire,
    trigger: &Trigger,
    _now: i64,
) -> Result<(), PortError> {
    let mut tx = store.pool.begin_with(READ_COMMITTED).await.map_err(internal)?;
    let id = physical_id(scope, &expected.id);
    let row = sqlx::query(&format!(
        "SELECT {SCHEDULE_COLUMNS}, generation FROM public.scarlett_schedules
         WHERE org_id=$1 AND project_id=$2 AND id=$3 FOR UPDATE"
    ))
    .bind(&scope.org).bind(scope.project).bind(&id)
    .fetch_optional(&mut *tx).await.map_err(internal)?
    .ok_or_else(|| PortError::NotFound("Schedule not found".to_owned()))?;
    let current = schedule_row(&row)?;
    if current != *expected {
        return Err(PortError::Conflict("Schedule changed since it was read".to_owned()));
    }
    let owner = current.owner.as_deref()
        .ok_or_else(|| PortError::Forbidden("Schedule needs an owner".to_owned()))?;
    let generation = row.try_get("generation").map_err(internal)?;
    lock_owners(&mut tx, &scope.org, &[owner]).await?;
    if !owner_has_capacity(&mut tx, &scope.org, owner).await? {
        return Err(PortError::Capacity(QUEUE_FULL.to_owned()));
    }
    insert_trigger(&mut tx, scope, &TriggerAdmission {
        id: &trigger.id,
        claim: &fire.claim_id,
        schedule_id: &id,
        generation,
        owner,
        slot: fire.scheduled_fire_at,
        now: trigger.actual_fire_at,
        kind: fire.trigger_kind,
        error: None,
    }).await?;
    tx.commit().await.map_err(internal)
}

enum Claim {
    Ready(PendingFire),
    Failed(String),
    Expired,
}

pub(crate) async fn take_pending_postgres(
    store: &PostgresStore,
    scope: &ProjectScope,
    now: i64,
    claim_id: Option<&str>,
) -> Result<Option<PendingFire>, PortError> {
    let mut retry_exclusions = Vec::<String>::new();
    let mut claim_error = None;
    for _ in 0..CLAIM_LIMIT {
        let mut tx = store.pool.begin_with(READ_COMMITTED).await.map_err(internal)?;
        let Some(row) = pending_candidate(&mut tx, scope, now, claim_id, &retry_exclusions).await? else {
            tx.commit().await.map_err(internal)?;
            break;
        };
        let id: String = row.try_get("id").map_err(internal)?;
        match claim_candidate(&mut tx, scope, now, &id, &row).await {
            Ok(claimed) => {
                tx.commit().await.map_err(internal)?;
                if claimed.is_some() {
                    return Ok(claimed);
                }
            }
            Err(error) => {
                tx.rollback().await.map_err(internal)?;
                tracing::warn!(trigger_id = %id, %error, "Schedule trigger claim failed");
                claim_error = Some(error);
                retry_exclusions.push(id);
            }
        }
    }
    match claim_error {
        Some(error) => Err(error),
        None => Ok(None),
    }
}

async fn pending_candidate(
    conn: &mut PgConnection,
    scope: &ProjectScope,
    now: i64,
    claim_id: Option<&str>,
    retry_exclusions: &[String],
) -> Result<Option<PgRow>, PortError> {
    sqlx::query(
        "SELECT t.* FROM public.scarlett_schedule_triggers t
         WHERE t.org_id=$1 AND t.project_id=$2 AND t.owner_user_id IS NOT NULL
           AND ($3::text IS NULL OR t.claim_id=$3)
           AND (t.outcome='pending' OR (t.outcome='running' AND t.actual_fire_at <= $4))
           AND t.id <> ALL($5::text[])
         ORDER BY t.actual_fire_at,t.id LIMIT 1 FOR UPDATE OF t SKIP LOCKED",
    )
    .bind(&scope.org).bind(scope.project).bind(claim_id)
    .bind(now.saturating_sub(RECOVERY_LEASE_MS)).bind(retry_exclusions)
    .fetch_optional(conn).await.map_err(internal)
}

async fn inspect_candidate(
    conn: &mut PgConnection,
    scope: &ProjectScope,
    now: i64,
    row: &PgRow,
) -> Result<Claim, PortError> {
    let schedule_id: &str = row.try_get("schedule_id").map_err(internal)?;
    let generation: Option<Uuid> = row.try_get("schedule_generation").map_err(internal)?;
    let schedule = sqlx::query(&format!(
        "SELECT {SCHEDULE_COLUMNS} FROM public.scarlett_schedules
         WHERE org_id=$1 AND project_id=$2 AND id=$3 AND generation=$4 AND owner_user_id IS NOT NULL"
    ))
    .bind(&scope.org).bind(scope.project).bind(schedule_id).bind(generation)
    .fetch_optional(conn).await.map_err(internal)?;
    let Some(schedule) = schedule else {
        return Ok(Claim::Failed(LEASE_EXPIRED.to_owned()));
    };
    let schedule = match schedule_row(&schedule) {
        Ok(schedule) => schedule,
        Err(error) => return Ok(Claim::Failed(error.to_string())),
    };
    let mut trigger = match trigger_row(row) {
        Ok(trigger) => trigger,
        Err(error) => return Ok(Claim::Failed(error.to_string())),
    };
    if trigger.outcome == TriggerOutcome::Running && !matches!(schedule.target, Target::Workflow(_)) {
        return Ok(Claim::Failed(if matches!(schedule.target, Target::Agent(_)) {
            AGENT_LEASE_EXPIRED
        } else {
            LEASE_EXPIRED
        }.to_owned()));
    }
    let Some(trigger_kind) = trigger.trigger_kind.filter(|_| !trigger.claim_id.is_empty()) else {
        return Ok(Claim::Failed("Schedule trigger has no claim identity".to_owned()));
    };
    if trigger.outcome == TriggerOutcome::Pending && trigger_kind == TriggerKind::ScheduleFire
        && schedule.end_at.is_some_and(|end| now > end)
    {
        return Ok(Claim::Expired);
    }
    let fire = Fire {
        schedule_id: trigger.schedule_id.clone(),
        claim_id: trigger.claim_id.clone(),
        scheduled_fire_at: trigger.scheduled_fire_at,
        trigger_kind,
    };
    trigger.outcome = TriggerOutcome::Running;
    trigger.actual_fire_at = now;
    Ok(Claim::Ready(PendingFire { schedule, fire, trigger }))
}

async fn claim_candidate(
    conn: &mut PgConnection,
    scope: &ProjectScope,
    now: i64,
    id: &str,
    row: &PgRow,
) -> Result<Option<PendingFire>, PortError> {
    match inspect_candidate(conn, scope, now, row).await? {
        Claim::Ready(pending) => {
            sqlx::query("UPDATE public.scarlett_schedule_triggers SET outcome='running', actual_fire_at=$2 WHERE id=$1")
                .bind(id).bind(now).execute(conn).await.map_err(internal)?;
            Ok(Some(pending))
        }
        Claim::Failed(error) => {
            sqlx::query(
                "UPDATE public.scarlett_schedule_triggers SET outcome='failed', run_id=NULL, error=$2
                 WHERE id=$1",
            )
            .bind(id).bind(error).execute(conn).await.map_err(internal)?;
            Ok(None)
        }
        Claim::Expired => {
            sqlx::query("UPDATE public.scarlett_schedule_triggers SET outcome='skipped', error='Schedule has expired' WHERE id=$1")
                .bind(id).execute(conn).await.map_err(internal)?;
            Ok(None)
        }
    }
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
    let id = physical_id(scope, &trigger.schedule_id);
    let updated = sqlx::query_scalar::<_, Option<Uuid>>(
        "UPDATE public.scarlett_schedule_triggers SET outcome=$6, run_id=$7, error=$8, actual_fire_at=$9
         WHERE org_id=$1 AND project_id=$2 AND schedule_id=$3 AND claim_id=$4 AND outcome='running' AND actual_fire_at=$5
         RETURNING schedule_generation",
    )
    .bind(&scope.org).bind(scope.project).bind(&id).bind(&trigger.claim_id).bind(trigger.actual_fire_at)
    .bind(outcome.outcome.as_str()).bind(&outcome.run_id).bind(&outcome.error).bind(now)
    .fetch_optional(&mut *tx).await.map_err(internal)?;
    if let (Some(Some(generation)), Some(TriggerKind::ScheduleFire)) = (updated, trigger.trigger_kind) {
        sqlx::query(
            "UPDATE public.scarlett_schedules SET last_fire_at=$5, last_run_id=$6, updated_at=$7, claim_id=NULL, claimed_at=NULL
             WHERE org_id=$1 AND project_id=$2 AND id=$3 AND generation=$4
               AND (last_fire_at IS NULL OR last_fire_at <= $5)",
        )
        .bind(&scope.org).bind(scope.project).bind(&id).bind(generation)
        .bind(trigger.scheduled_fire_at).bind(&outcome.run_id).bind(now)
        .execute(&mut *tx).await.map_err(internal)?;
    }
    tx.commit().await.map_err(internal)?;
    Ok(updated.is_some())
}
