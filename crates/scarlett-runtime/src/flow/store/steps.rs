use std::time::Duration;

use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use super::codec::unpack;
use super::inbox::enqueue_locked;
use super::types::{Repeat, StepClaim, StepKey, validate_json};

const MAX_TTL_MS: i64 = 30_000;

/// Maximum steer commands drained from `flow.run_signal` per maintain tick.
pub const MAX_PENDING_STEER: i64 = 64;
const MAX_DEDUPE_KEY: usize = 128;

/// One unacknowledged steer command addressed at the exact claimed attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingSteer {
    pub command_id: Uuid,
    pub dedupe_key: String,
    pub node: String,
    pub text: String,
}

fn steer_claim_valid(claim: &StepClaim) -> bool {
    claim.claim_no >= 1
        && !claim.owner.is_empty()
        && claim.key.execution >= 0
        && claim.key.attempt >= 0
}

fn steer_dedupe_valid(dedupe_key: &str) -> bool {
    !dedupe_key.is_empty()
        && dedupe_key.len() <= MAX_DEDUPE_KEY
        && dedupe_key.bytes().all(|byte| byte.is_ascii_graphic())
}

fn steer_text_valid(text: &str) -> bool {
    !text.is_empty() && text.len() <= super::types::MAX_PAYLOAD
}

fn steer_params(claim: &StepClaim) -> Result<(), sqlx::Error> {
    if !steer_claim_valid(claim) {
        return Err(sqlx::Error::Protocol(
            "invalid steer claim identity".into(),
        ));
    }
    Ok(())
}

/// Pending steer commands for exactly `(key, claim_no)` of this claim.
///
/// The claim identity fence is part of the query, so a worker holding a stale
/// claim never observes a steer addressed at a newer attempt.
pub async fn pending_steer(
    pool: &PgPool,
    claim: &StepClaim,
    limit: i64,
) -> Result<Vec<PendingSteer>, sqlx::Error> {
    steer_params(claim)?;
    let bounded = limit.clamp(1, MAX_PENDING_STEER);
    let rows = sqlx::query(
        "SELECT command_id,dedupe_key,stage,text FROM flow.run_signal
         WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4 AND claim_no=$5
           AND kind='steer' AND acked_at IS NULL AND outcome IS NULL
         ORDER BY requested_at,command_id LIMIT $6",
    )
    .bind(claim.key.run_id)
    .bind(claim.key.execution)
    .bind(claim.key.firing)
    .bind(claim.key.attempt)
    .bind(claim.claim_no)
    .bind(bounded)
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|row| {
            Ok(PendingSteer {
                command_id: row.try_get("command_id")?,
                dedupe_key: row.try_get("dedupe_key")?,
                node: row.try_get::<Option<String>, _>("stage")?.unwrap_or_default(),
                text: row.try_get::<Option<String>, _>("text")?.unwrap_or_default(),
            })
        })
        .collect()
}

/// Locks one pending steer row inside the caller's transaction.
///
/// Re-checks the full claim identity so a row can never be applied or
/// acknowledged by a claimant other than the one it was addressed to.
pub async fn lock_pending_steer(
    tx: &mut Transaction<'_, Postgres>,
    claim: &StepClaim,
    pending: &PendingSteer,
) -> Result<bool, sqlx::Error> {
    steer_params(claim)?;
    if !steer_dedupe_valid(&pending.dedupe_key)
        || pending.node.is_empty()
        || pending.node.len() > 64
        || !pending.node.is_ascii()
        || !steer_text_valid(&pending.text)
    {
        return Err(sqlx::Error::Protocol(
            "invalid steer delivery parameters".into(),
        ));
    }
    if !lock_run_before_step(tx, claim.key).await? {
        return Ok(false);
    }
    let active = sqlx::query(
        "SELECT 1 FROM flow.step WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4
         AND state='running' AND claim_no=$5 AND claimed_by=$6 AND claim_until > clock_timestamp()
         FOR UPDATE",
    )
    .bind(claim.key.run_id)
    .bind(claim.key.execution)
    .bind(claim.key.firing)
    .bind(claim.key.attempt)
    .bind(claim.claim_no)
    .bind(&claim.owner)
    .fetch_optional(&mut **tx)
    .await?;
    if active.is_none() {
        return Ok(false);
    }
    let row = sqlx::query(
        "SELECT 1 FROM flow.run_signal
         WHERE command_id=$1 AND run_id=$2 AND execution=$3 AND firing=$4 AND attempt=$5
           AND claim_no=$6 AND kind='steer' AND acked_at IS NULL AND outcome IS NULL
         FOR UPDATE",
    )
    .bind(pending.command_id)
    .bind(claim.key.run_id)
    .bind(claim.key.execution)
    .bind(claim.key.firing)
    .bind(claim.key.attempt)
    .bind(claim.claim_no)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row.is_some())
}

/// Acknowledges a steer row inside the caller's transaction.
///
/// Must be called in the same transaction as the session delivery so the
/// applied effect and the acknowledgement commit or roll back together.
pub async fn ack_steer(
    tx: &mut Transaction<'_, Postgres>,
    claim: &StepClaim,
    command_id: Uuid,
) -> Result<bool, sqlx::Error> {
    steer_params(claim)?;
    let result = sqlx::query(
        "UPDATE flow.run_signal
         SET acked_at=clock_timestamp()
         WHERE command_id=$1 AND run_id=$2 AND execution=$3 AND firing=$4 AND attempt=$5
           AND claim_no=$6 AND kind='steer' AND acked_at IS NULL",
    )
    .bind(command_id)
    .bind(claim.key.run_id)
    .bind(claim.key.execution)
    .bind(claim.key.firing)
    .bind(claim.key.attempt)
    .bind(claim.claim_no)
    .execute(&mut **tx)
    .await?;
    Ok(result.rows_affected() == 1)
}

fn claim_params_valid(machine: &str, owner: &str, ttl_ms: i64) -> bool {
    assert!(MAX_TTL_MS > 0);
    assert!(MAX_TTL_MS < i64::MAX);
    !machine.is_empty() && !owner.is_empty() && ttl_ms > 0 && ttl_ms <= MAX_TTL_MS
}

fn renew_params_valid(owner: &str, ttl_ms: i64) -> bool {
    assert!(MAX_TTL_MS > 0);
    assert!(MAX_TTL_MS < i64::MAX);
    !owner.is_empty() && ttl_ms > 0 && ttl_ms <= MAX_TTL_MS
}

pub async fn claim(
    pool: &PgPool,
    queue: &str,
    machine: &str,
    owner: &str,
    ttl_ms: i64,
) -> Result<Option<StepClaim>, sqlx::Error> {
    let claimed = claim_for(pool, queue, machine, owner, ttl_ms, None).await?;
    Ok(claimed.map(|(claim, _)| claim))
}

pub(crate) async fn claim_for(
    pool: &PgPool,
    queue: &str,
    machine: &str,
    owner: &str,
    ttl_ms: i64,
    version: Option<i32>,
) -> Result<Option<(StepClaim, Option<Duration>)>, sqlx::Error> {
    if !claim_params_valid(machine, owner, ttl_ms) {
        return Err(sqlx::Error::Protocol(
            "invalid step claim parameters".into(),
        ));
    }
    assert!(ttl_ms > 0);
    assert!(ttl_ms <= MAX_TTL_MS);
    let mut tx = pool.begin().await?;
    for pinned in [true, false] {
        let row = fetch_candidate(&mut tx, queue, machine, version, pinned).await?;
        let Some(row) = row else { continue };
        let claim_no = next_claim_no(&row)?;
        let Some(left) = update_claimed(&mut tx, &row, claim_no, owner, ttl_ms).await? else {
            if pinned {
                tx.rollback().await?;
                tx = pool.begin().await?;
            }
            continue;
        };
        // A claimant that died after the producer accepted a steer would
        // otherwise strand it: every drain is fenced on one exact claim_no.
        adopt_unresolved_steer(&mut tx, &row, claim_no).await?;
        let result = build_claim(row, claim_no, owner)?;
        tx.commit().await?;
        return Ok(Some((result, left)));
    }
    tx.rollback().await?;
    Ok(None)
}

async fn fetch_candidate(
    tx: &mut Transaction<'_, Postgres>,
    queue: &str,
    machine: &str,
    version: Option<i32>,
    pinned: bool,
) -> Result<Option<sqlx::postgres::PgRow>, sqlx::Error> {
    assert!(!pinned || !machine.is_empty());
    match version {
        None => {}
        Some(v) => assert!(v > 0),
    }
    let machine = if pinned { machine } else { "" };
    let row = sqlx::query(
        "SELECT s.run_id,s.execution,s.firing,s.attempt,s.body,s.claim_no,s.repeat
         FROM flow.step s JOIN flow.run r USING (run_id, execution, shard)
         JOIN flow.shard h USING (shard, engine_version)
         WHERE r.status IN ('running','waiting-budget') AND s.queue=$1 AND s.queue <> 'wait'
           AND ($3::integer IS NULL OR r.engine_version=$3)
           AND (s.queue <> 'local_lease' OR s.local_lease IS NULL)
           AND s.state='queued' AND s.machine=$2
           AND NOT EXISTS (SELECT 1 FROM flow.hold p WHERE p.run_id=s.run_id)
           AND NOT EXISTS (SELECT 1 FROM flow.timer t WHERE t.run_id=s.run_id AND t.execution=s.execution AND t.firing=s.firing AND t.attempt=s.attempt AND t.kind IN ('timeout','cancel_grace','stall','run_stall') AND t.due_at <= statement_timestamp())
         ORDER BY s.created_at,s.run_id,s.execution,s.firing,s.attempt
         LIMIT 1 FOR UPDATE OF s SKIP LOCKED",
    )
    .bind(queue)
    .bind(machine)
    .bind(version)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row)
}

fn next_claim_no(row: &sqlx::postgres::PgRow) -> Result<i64, sqlx::Error> {
    let claim_no = row
        .try_get::<i64, _>("claim_no")?
        .checked_add(1)
        .ok_or_else(|| sqlx::Error::Protocol("claim generation overflow".into()))?;
    assert!(claim_no >= 1);
    Ok(claim_no)
}

async fn update_claimed(
    tx: &mut Transaction<'_, Postgres>,
    row: &sqlx::postgres::PgRow,
    claim_no: i64,
    owner: &str,
    ttl_ms: i64,
) -> Result<Option<Option<Duration>>, sqlx::Error> {
    assert!(claim_no >= 1);
    assert!(ttl_ms > 0);
    assert!(ttl_ms <= MAX_TTL_MS);
    let run_id: Uuid = row.try_get("run_id")?;
    let execution: i32 = row.try_get("execution")?;
    let firing: i64 = row.try_get("firing")?;
    let attempt: i32 = row.try_get("attempt")?;
    let left = sqlx::query_scalar::<_, Option<i64>>("UPDATE flow.step SET state='running',claim_no=$5,claimed_by=$6,started_at=clock_timestamp(),claim_until=clock_timestamp()+($7::bigint*interval '1 millisecond') WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4 AND state='queued' AND NOT EXISTS (SELECT 1 FROM flow.timer t WHERE t.run_id=$1 AND t.execution=$2 AND t.firing=$3 AND t.attempt=$4 AND t.kind IN ('timeout','cancel_grace','stall','run_stall') AND t.due_at <= clock_timestamp()) RETURNING (SELECT floor(extract(epoch FROM min(t.due_at) - clock_timestamp()) * 1000)::bigint FROM flow.timer t WHERE t.run_id=$1 AND t.execution=$2 AND t.firing=$3 AND t.attempt=$4 AND t.kind IN ('timeout','cancel_grace'))")
        .bind(run_id)
        .bind(execution)
        .bind(firing)
        .bind(attempt)
        .bind(claim_no)
        .bind(owner)
        .bind(ttl_ms)
        .fetch_optional(&mut **tx)
        .await?;
    Ok(left.map(|ms| ms.map(|ms| Duration::from_millis(u64::try_from(ms).unwrap_or(0)))))
}

/// Re-addresses steers a previous claimant left unresolved to this claim.
///
/// The producer only records a row for a claim generation it observed running,
/// and `claim_no` increases monotonically, so an unresolved row naming a lower
/// generation can never still be drained by its original claimant: that
/// claimant lost the fence and every read, lock and acknowledgement below is
/// fenced on the exact `(key, claim_no)`. Adopting it here is what keeps an
/// accepted steer from being lost when a worker dies between recording and
/// delivery. Rows naming a higher generation are left untouched.
///
/// This runs inside the claim transaction while the step row is locked, so the
/// new claim generation and the re-addressing commit or roll back together.
async fn adopt_unresolved_steer(
    tx: &mut Transaction<'_, Postgres>,
    row: &sqlx::postgres::PgRow,
    claim_no: i64,
) -> Result<bool, sqlx::Error> {
    assert!(claim_no >= 1);
    let result = sqlx::query(
        "UPDATE flow.run_signal SET claim_no=$5
         WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4
           AND claim_no<$5 AND kind='steer' AND outcome IS NULL AND acked_at IS NULL",
    )
    .bind(row.try_get::<Uuid, _>("run_id")?)
    .bind(row.try_get::<i32, _>("execution")?)
    .bind(row.try_get::<i64, _>("firing")?)
    .bind(row.try_get::<i32, _>("attempt")?)
    .bind(claim_no)
    .execute(&mut **tx)
    .await?;
    Ok(result.rows_affected() > 0)
}

fn build_claim(
    row: sqlx::postgres::PgRow,
    claim_no: i64,
    owner: &str,
) -> Result<StepClaim, sqlx::Error> {
    assert!(claim_no >= 1);
    assert!(!owner.is_empty());
    let run_id: Uuid = row.try_get("run_id")?;
    let execution: i32 = row.try_get("execution")?;
    let firing: i64 = row.try_get("firing")?;
    let attempt: i32 = row.try_get("attempt")?;
    Ok(StepClaim {
        key: StepKey {
            run_id,
            execution,
            firing,
            attempt,
        },
        claim_no,
        owner: owner.to_owned(),
        body: unpack(&row.try_get::<Vec<u8>, _>("body")?)?,
        repeat: Repeat::parse(&row.try_get::<String, _>("repeat")?)?,
        signal: None,
    })
}

pub async fn renew(
    pool: &PgPool,
    claim: &StepClaim,
    ttl_ms: i64,
) -> Result<Option<String>, sqlx::Error> {
    if !renew_params_valid(&claim.owner, ttl_ms) {
        return Err(sqlx::Error::Protocol(
            "invalid step renewal parameters".into(),
        ));
    }
    assert!(ttl_ms > 0);
    assert!(ttl_ms <= MAX_TTL_MS);
    if claim.claim_no < 1 {
        return Ok(None);
    }
    let mut tx = pool.begin().await?;
    let locked = lock_claim(&mut tx, claim).await?;
    let Some(_) = locked else {
        tx.rollback().await?;
        return Ok(None);
    };
    let row = renew_update(&mut tx, claim, ttl_ms).await?;
    let Some(row) = row else {
        tx.rollback().await?;
        return Ok(None);
    };
    let signal = row.try_get::<Option<String>, _>("signal")?;
    tx.commit().await?;
    match signal {
        Some(value) => Ok(Some(value)),
        None => Ok(Some(String::new())),
    }
}

async fn lock_claim(
    tx: &mut Transaction<'_, Postgres>,
    claim: &StepClaim,
) -> Result<Option<sqlx::postgres::PgRow>, sqlx::Error> {
    assert!(claim.claim_no >= 1);
    assert!(!claim.owner.is_empty());
    let row = sqlx::query(
        "SELECT 1 FROM flow.step
         WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4
           AND state='running' AND claim_no=$5 AND claimed_by=$6
         FOR UPDATE",
    )
    .bind(claim.key.run_id)
    .bind(claim.key.execution)
    .bind(claim.key.firing)
    .bind(claim.key.attempt)
    .bind(claim.claim_no)
    .bind(&claim.owner)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row)
}

async fn renew_update(
    tx: &mut Transaction<'_, Postgres>,
    claim: &StepClaim,
    ttl_ms: i64,
) -> Result<Option<sqlx::postgres::PgRow>, sqlx::Error> {
    assert!(ttl_ms > 0);
    assert!(ttl_ms <= MAX_TTL_MS);
    let row = sqlx::query("UPDATE flow.step SET claim_until = clock_timestamp() + ($6::bigint * interval '1 millisecond') WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4 AND state='running' AND claim_no=$5 AND claimed_by=$7 AND claim_until > clock_timestamp() AND NOT EXISTS (SELECT 1 FROM flow.timer t WHERE t.run_id=$1 AND t.execution=$2 AND t.firing=$3 AND t.attempt=$4 AND t.kind IN ('timeout','cancel_grace','stall','run_stall') AND t.due_at <= clock_timestamp()) RETURNING signal")
        .bind(claim.key.run_id)
        .bind(claim.key.execution)
        .bind(claim.key.firing)
        .bind(claim.key.attempt)
        .bind(claim.claim_no)
        .bind(ttl_ms)
        .bind(&claim.owner)
        .fetch_optional(&mut **tx)
        .await?;
    Ok(row)
}

async fn lock_run_before_step(
    tx: &mut Transaction<'_, Postgres>,
    key: StepKey,
) -> Result<bool, sqlx::Error> {
    assert!(key.run_id != Uuid::nil());
    Ok(sqlx::query("SELECT 1 FROM flow.run WHERE run_id = $1 AND execution = $2 AND status IN ('running','waiting-budget') FOR UPDATE")
        .bind(key.run_id)
        .bind(key.execution)
        .fetch_optional(&mut **tx)
        .await?
        .is_some())
}

fn is_retryable_deadlock(error: &sqlx::Error) -> bool {
    matches!(error, sqlx::Error::Database(db)
        if matches!(db.code().as_deref(), Some("40P01") | Some("40001")))
}

pub async fn complete(pool: &PgPool, claim: &StepClaim, body: &str) -> Result<bool, sqlx::Error> {
    complete_with_capture(pool, claim, body, None).await
}

pub(crate) async fn complete_with_capture(
    pool: &PgPool, claim: &StepClaim, body: &str,
    capture: Option<&crate::api_runs::stage_checkpoints::Capture>,
) -> Result<bool, sqlx::Error> {
    let mut attempt = 0;
    loop {
        match complete_once(pool, claim, body, capture).await {
            Ok(done) => return Ok(done),
            Err(error) if is_retryable_deadlock(&error) && attempt < 3 => attempt += 1,
            Err(error) => return Err(error),
        }
    }
}

async fn complete_once(
    pool: &PgPool, claim: &StepClaim, body: &str,
    capture: Option<&crate::api_runs::stage_checkpoints::Capture>,
) -> Result<bool, sqlx::Error> {
    validate_json(body, super::types::MAX_PAYLOAD)?;
    assert!(body.len() > 0);
    if claim.claim_no < 1 || claim.owner.is_empty() {
        return Ok(false);
    }
    assert!(claim.claim_no >= 1);
    let mut tx: Transaction<'_, Postgres> = pool.begin().await?;
    if !lock_run_before_step(&mut tx, claim.key).await? {
        tx.rollback().await?;
        return Ok(false);
    }
    let locked = lock_complete(&mut tx, claim).await?;
    let Some(locked) = locked else {
        tx.rollback().await?;
        return Ok(false);
    };
    let until: chrono::DateTime<chrono::Utc> = locked.try_get("claim_until")?;
    let now: chrono::DateTime<chrono::Utc> = fetch_now(&mut tx).await?;
    let signal: Option<String> = locked.try_get("signal")?;
    let queue: String = locked.try_get("queue")?;
    if queue == "publish" && !publication_completion_verified(&mut tx, claim, body).await? {
        tx.rollback().await?;
        return Ok(false);
    }
    let persisted: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM public.scarlett_stage_checkpoint_intents WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4 AND checkpoint_sha IS NOT NULL AND outcome=$5)",
    ).bind(claim.key.run_id).bind(claim.key.execution).bind(claim.key.firing).bind(claim.key.attempt).bind(body)
        .fetch_one(&mut *tx).await?;
    if until <= now || (signal.is_some() && !persisted) {
        tx.rollback().await?;
        return Ok(false);
    }
    let due = fetch_due(&mut tx, claim).await?;
    if due.is_some() {
        tx.rollback().await?;
        return Ok(false);
    }
    let row = update_complete(&mut tx, claim, persisted).await?;
    let Some(_) = row else {
        tx.rollback().await?;
        return Ok(false);
    };
    if let Some(capture) = capture {
        capture.record(pool, &mut tx, claim.key).await.map_err(|error| match error {
            crate::api_runs::blobs::BlobError::Database(error) => error,
            _ => sqlx::Error::Protocol("could not record workspace checkpoint".into()),
        })?;
    }
    let key = step_key(claim);
    let inserted = enqueue_locked(&mut tx, claim.key.run_id, &key, body).await?;
    if !inserted {
        tx.rollback().await?;
        return Ok(false);
    }
    delete_timers(&mut tx, claim).await?;
    tx.commit().await?;
    Ok(inserted)
}

async fn publication_completion_verified(
    tx: &mut Transaction<'_, Postgres>, claim: &StepClaim, body: &str,
) -> Result<bool, sqlx::Error> {
    let value: serde_json::Value = serde_json::from_str(body)
        .map_err(|_| sqlx::Error::Protocol("invalid publication completion".into()))?;
    let status = value.get("Finished").and_then(|v| v.get("outcome"))
        .and_then(|v| v.get("status")).and_then(serde_json::Value::as_str);
    match status {
        Some("failure" | "timed_out" | "skipped" | "cancelled") => Ok(true),
        Some("success" | "partial_success") => Ok(
            super::effect_receipt::recorded(tx, claim.key, claim.claim_no).await?.as_deref() == Some(body),
        ),
        _ => Ok(false),
    }
}

async fn lock_complete(
    tx: &mut Transaction<'_, Postgres>,
    claim: &StepClaim,
) -> Result<Option<sqlx::postgres::PgRow>, sqlx::Error> {
    assert!(claim.claim_no >= 1);
    assert!(!claim.owner.is_empty());
    let row = sqlx::query(
        "SELECT signal, claim_until, queue FROM flow.step
         WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4
           AND state='running' AND claim_no=$5 AND claimed_by=$6
         FOR UPDATE",
    )
    .bind(claim.key.run_id)
    .bind(claim.key.execution)
    .bind(claim.key.firing)
    .bind(claim.key.attempt)
    .bind(claim.claim_no)
    .bind(&claim.owner)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row)
}

async fn fetch_now(
    tx: &mut Transaction<'_, Postgres>,
) -> Result<chrono::DateTime<chrono::Utc>, sqlx::Error> {
    let now: chrono::DateTime<chrono::Utc> = sqlx::query("SELECT clock_timestamp() AS now")
        .fetch_one(&mut **tx)
        .await?
        .try_get("now")?;
    assert!(now.timestamp() >= 0);
    assert!(now.timestamp_subsec_nanos() < 1_000_000_000);
    Ok(now)
}

async fn fetch_due(
    tx: &mut Transaction<'_, Postgres>,
    claim: &StepClaim,
) -> Result<Option<sqlx::postgres::PgRow>, sqlx::Error> {
    assert!(claim.claim_no >= 1);
    assert!(!claim.owner.is_empty());
    let row = sqlx::query("SELECT 1 FROM flow.timer WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4 AND kind IN ('timeout','cancel_grace','stall','run_stall') AND due_at <= clock_timestamp()")
        .bind(claim.key.run_id)
        .bind(claim.key.execution)
        .bind(claim.key.firing)
        .bind(claim.key.attempt)
        .fetch_optional(&mut **tx)
        .await?;
    Ok(row)
}

async fn update_complete(
    tx: &mut Transaction<'_, Postgres>,
    claim: &StepClaim,
    persisted: bool,
) -> Result<Option<sqlx::postgres::PgRow>, sqlx::Error> {
    assert!(claim.claim_no >= 1);
    assert!(!claim.owner.is_empty());
    let row = sqlx::query(
        "UPDATE flow.step SET state = 'done', claimed_by = NULL, claim_until = NULL, finished_at = clock_timestamp()
         WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4
           AND state = 'running' AND claim_no = $5 AND claimed_by = $6
           AND (signal IS NULL OR $7) AND claim_until > clock_timestamp()
           AND NOT EXISTS (SELECT 1 FROM flow.timer t WHERE t.run_id=$1 AND t.execution=$2 AND t.firing=$3 AND t.attempt=$4 AND t.kind IN ('timeout','cancel_grace','stall','run_stall') AND t.due_at <= clock_timestamp())
         RETURNING execution, firing, attempt",
    )
    .bind(claim.key.run_id)
    .bind(claim.key.execution)
    .bind(claim.key.firing)
    .bind(claim.key.attempt)
    .bind(claim.claim_no)
    .bind(&claim.owner)
    .bind(persisted)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row)
}

fn step_key(claim: &StepClaim) -> String {
    assert!(claim.key.execution >= 0);
    assert!(claim.key.attempt >= 0);
    format!(
        "step:{}:{}:{}",
        claim.key.execution, claim.key.firing, claim.key.attempt
    )
}

async fn delete_timers(
    tx: &mut Transaction<'_, Postgres>,
    claim: &StepClaim,
) -> Result<(), sqlx::Error> {
    assert!(claim.claim_no >= 1);
    assert!(!claim.owner.is_empty());
    sqlx::query(
        "DELETE FROM flow.timer
         WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4
           AND kind IN ('timeout','cancel_grace','stall','run_stall')",
    )
    .bind(claim.key.run_id)
    .bind(claim.key.execution)
    .bind(claim.key.firing)
    .bind(claim.key.attempt)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Resolves steers still pending for an attempt that is no longer running.
///
/// Cancellation and completion close the attempt without delivering every
/// accepted steer, so each leftover row is recorded as `stale` with its
/// acknowledgement. The row keeps its original claim fence: this records that
/// the command was never delivered, it does not deliver it late. A steer that
/// was already applied to a session turn is untouched.
///
/// The run lock serializes this sweep with `request_signal_in`: a producer
/// cannot observe a running attempt, lose the terminal transition, then insert
/// an unresolved row after this sweep has passed.
pub async fn ack_finished_steer(pool: &PgPool, key: StepKey) -> Result<(), sqlx::Error> {
    if key.run_id.is_nil() || key.execution < 0 || key.firing < 1 || key.attempt < 0 {
        return Err(sqlx::Error::Protocol(
            "invalid finished steer identity".into(),
        ));
    }
    let mut tx = pool.begin().await?;
    // request_signal_in takes this lock before checking the live attempt and
    // inserting. Taking it here too prevents a producer from committing a new
    // pending row immediately after this sweep has observed the terminal step.
    let locked = sqlx::query_scalar::<_, i32>(
        "SELECT execution FROM flow.run
         WHERE run_id=$1 AND engine_version=$2 FOR NO KEY UPDATE",
    )
    .bind(key.run_id)
    .bind(crate::flow::owner::ENGINE_VERSION)
    .fetch_optional(&mut *tx)
    .await?;
    if locked != Some(key.execution) {
        tx.rollback().await?;
        return Ok(());
    }
    sqlx::query(
        "UPDATE flow.run_signal r
         SET outcome='stale', applied_at=clock_timestamp(), acked_at=clock_timestamp()
         WHERE r.run_id=$1 AND r.execution=$2 AND r.firing=$3 AND r.attempt=$4
           AND r.kind='steer' AND r.outcome IS NULL AND r.acked_at IS NULL
           AND NOT EXISTS (
               SELECT 1 FROM flow.step s
               WHERE s.run_id=r.run_id AND s.execution=r.execution
                 AND s.firing=r.firing AND s.attempt=r.attempt AND s.state='running'
           )",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Steer never enters the cancel/kill `signal` column; it is drained through
/// [`pending_steer`] instead, so `renew` keeps its existing contract.
pub async fn acknowledge_cancel(pool: &PgPool, claim: &StepClaim) -> Result<bool, sqlx::Error> {
    acknowledge_signal(pool, claim, "cancel", "cancelled").await
}

pub async fn acknowledge_kill(pool: &PgPool, claim: &StepClaim) -> Result<bool, sqlx::Error> {
    acknowledge_signal(pool, claim, "kill", "killed").await
}

async fn acknowledge_signal(
    pool: &PgPool,
    claim: &StepClaim,
    expected: &str,
    class: &str,
) -> Result<bool, sqlx::Error> {
    let mut attempt = 0;
    loop {
        match acknowledge_signal_once(pool, claim, expected, class).await {
            Ok(done) => return Ok(done),
            Err(error) if is_retryable_deadlock(&error) && attempt < 3 => attempt += 1,
            Err(error) => return Err(error),
        }
    }
}

async fn acknowledge_signal_once(
    pool: &PgPool,
    claim: &StepClaim,
    expected: &str,
    class: &str,
) -> Result<bool, sqlx::Error> {
    assert!(!expected.is_empty());
    assert!(!class.is_empty());
    if claim.claim_no < 1 || claim.owner.is_empty() {
        return Ok(false);
    }
    assert!(claim.claim_no >= 1);
    let mut tx = pool.begin().await?;
    if !lock_run_before_step(&mut tx, claim.key).await? {
        tx.rollback().await?;
        return Ok(false);
    }
    let locked = lock_signal(&mut tx, claim).await?;
    let Some(locked) = locked else {
        tx.rollback().await?;
        return Ok(false);
    };
    let signal: Option<String> = locked.try_get("signal")?;
    match signal {
        Some(value) if value == expected => {}
        Some(_) => {
            tx.rollback().await?;
            return Ok(false);
        }
        None => {
            tx.rollback().await?;
            return Ok(false);
        }
    }
    let done = update_signal_done(&mut tx, claim).await?;
    let Some(_) = done else {
        tx.rollback().await?;
        return Ok(false);
    };
    let body = signal_body(claim, class);
    let key = step_key(claim);
    if !enqueue_locked(&mut tx, claim.key.run_id, &key, &body).await? {
        tx.rollback().await?;
        return Ok(false);
    }
    delete_timers(&mut tx, claim).await?;
    tx.commit().await?;
    Ok(true)
}

async fn lock_signal(
    tx: &mut Transaction<'_, Postgres>,
    claim: &StepClaim,
) -> Result<Option<sqlx::postgres::PgRow>, sqlx::Error> {
    assert!(claim.claim_no >= 1);
    assert!(!claim.owner.is_empty());
    let row = sqlx::query("SELECT signal FROM flow.step WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4 AND state='running' AND claim_no=$5 AND claimed_by=$6 FOR UPDATE")
        .bind(claim.key.run_id)
        .bind(claim.key.execution)
        .bind(claim.key.firing)
        .bind(claim.key.attempt)
        .bind(claim.claim_no)
        .bind(&claim.owner)
        .fetch_optional(&mut **tx)
        .await?;
    Ok(row)
}

async fn update_signal_done(
    tx: &mut Transaction<'_, Postgres>,
    claim: &StepClaim,
) -> Result<Option<sqlx::postgres::PgRow>, sqlx::Error> {
    assert!(claim.claim_no >= 1);
    assert!(!claim.owner.is_empty());
    let row = sqlx::query("UPDATE flow.step SET state='done',claimed_by=NULL,claim_until=NULL,finished_at=clock_timestamp() WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4 AND state='running' AND claim_no=$5 AND claimed_by=$6 AND claim_until > clock_timestamp() AND NOT EXISTS (SELECT 1 FROM flow.timer t WHERE t.run_id=$1 AND t.execution=$2 AND t.firing=$3 AND t.attempt=$4 AND t.kind IN ('timeout','cancel_grace','stall','run_stall') AND t.due_at <= clock_timestamp()) RETURNING execution")
        .bind(claim.key.run_id)
        .bind(claim.key.execution)
        .bind(claim.key.firing)
        .bind(claim.key.attempt)
        .bind(claim.claim_no)
        .bind(&claim.owner)
        .fetch_optional(&mut **tx)
        .await?;
    Ok(row)
}

fn signal_body(claim: &StepClaim, class: &str) -> String {
    assert!(!class.is_empty());
    assert!(claim.claim_no >= 1);
    format!(
        "{{\"class\":\"{}\",\"execution\":{},\"firing\":{},\"attempt\":{}}}",
        class, claim.key.execution, claim.key.firing, claim.key.attempt
    )
}
