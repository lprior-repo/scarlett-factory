use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use super::codec::unpack;
use super::inbox::enqueue_locked;
use super::types::{Repeat, StepClaim, StepKey, validate_json};

const MAX_TTL_MS: i64 = 30_000;

pub async fn claim(
    pool: &PgPool,
    queue: &str,
    machine: &str,
    owner: &str,
    ttl_ms: i64,
) -> Result<Option<StepClaim>, sqlx::Error> {
    claim_for(pool, queue, machine, owner, ttl_ms, None).await
}

pub(crate) async fn claim_for(
    pool: &PgPool,
    queue: &str,
    machine: &str,
    owner: &str,
    ttl_ms: i64,
    version: Option<i32>,
) -> Result<Option<StepClaim>, sqlx::Error> {
    if machine.is_empty() || owner.is_empty() || ttl_ms <= 0 || ttl_ms > MAX_TTL_MS {
        return Err(sqlx::Error::Protocol(
            "invalid step claim parameters".into(),
        ));
    }
    let mut tx = pool.begin().await?;
    for pinned in [true, false] {
        let row = sqlx::query(
            "SELECT s.run_id,s.execution,s.firing,s.attempt,s.body,s.claim_no,s.repeat
             FROM flow.step s JOIN flow.run r USING (run_id, execution, shard)
             JOIN flow.shard h USING (shard, engine_version)
             WHERE r.status='running' AND s.queue=$1 AND s.queue <> 'wait'
               AND ($3::integer IS NULL OR r.engine_version=$3)
               AND (s.queue <> 'local_lease' OR s.local_lease IS NULL)
               AND s.state='queued' AND s.machine=$2
               AND NOT EXISTS (SELECT 1 FROM flow.timer t WHERE t.run_id=s.run_id AND t.execution=s.execution AND t.firing=s.firing AND t.attempt=s.attempt AND t.kind IN ('timeout','cancel_grace') AND t.due_at <= statement_timestamp())
             ORDER BY s.created_at,s.run_id,s.execution,s.firing,s.attempt
             LIMIT 1 FOR UPDATE OF s SKIP LOCKED",
        )
        .bind(queue).bind(if pinned { machine } else { "" }).bind(version)
        .fetch_optional(&mut *tx).await?;
        let Some(row) = row else { continue };
        let run_id: Uuid = row.try_get("run_id")?;
        let execution: i32 = row.try_get("execution")?;
        let firing: i64 = row.try_get("firing")?;
        let attempt: i32 = row.try_get("attempt")?;
        let claim_no = row
            .try_get::<i64, _>("claim_no")?
            .checked_add(1)
            .ok_or_else(|| sqlx::Error::Protocol("claim generation overflow".into()))?;
        let updated = sqlx::query("UPDATE flow.step SET state='running',claim_no=$5,claimed_by=$6,claim_until=clock_timestamp()+($7::bigint*interval '1 millisecond') WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4 AND state='queued' AND NOT EXISTS (SELECT 1 FROM flow.timer t WHERE t.run_id=$1 AND t.execution=$2 AND t.firing=$3 AND t.attempt=$4 AND t.kind IN ('timeout','cancel_grace') AND t.due_at <= clock_timestamp())")
            .bind(run_id).bind(execution).bind(firing).bind(attempt).bind(claim_no).bind(owner).bind(ttl_ms).execute(&mut *tx).await?;
        if updated.rows_affected() != 1 {
            if pinned {
                tx.rollback().await?;
                tx = pool.begin().await?;
            }
            continue;
        }
        let result = StepClaim {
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
        };
        tx.commit().await?;
        return Ok(Some(result));
    }
    tx.rollback().await?;
    Ok(None)
}

pub async fn renew(
    pool: &PgPool,
    claim: &StepClaim,
    ttl_ms: i64,
) -> Result<Option<String>, sqlx::Error> {
    if claim.owner.is_empty() || ttl_ms <= 0 || ttl_ms > MAX_TTL_MS {
        return Err(sqlx::Error::Protocol(
            "invalid step renewal parameters".into(),
        ));
    }
    let mut tx = pool.begin().await?;
    let locked = sqlx::query(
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
    .fetch_optional(&mut *tx)
    .await?;
    let Some(_) = locked else {
        tx.rollback().await?;
        return Ok(None);
    };
    let row = sqlx::query("UPDATE flow.step SET claim_until = clock_timestamp() + ($6::bigint * interval '1 millisecond') WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4 AND state='running' AND claim_no=$5 AND claimed_by=$7 AND claim_until > clock_timestamp() AND NOT EXISTS (SELECT 1 FROM flow.timer t WHERE t.run_id=$1 AND t.execution=$2 AND t.firing=$3 AND t.attempt=$4 AND t.kind IN ('timeout','cancel_grace') AND t.due_at <= clock_timestamp()) RETURNING signal")
        .bind(claim.key.run_id).bind(claim.key.execution).bind(claim.key.firing).bind(claim.key.attempt)
        .bind(claim.claim_no).bind(ttl_ms).bind(&claim.owner)
        .fetch_optional(&mut *tx).await?;
    let Some(row) = row else {
        tx.rollback().await?;
        return Ok(None);
    };
    let signal = row.try_get::<Option<String>, _>("signal")?;
    tx.commit().await?;
    Ok(Some(signal.unwrap_or_default()))
}

pub async fn complete(pool: &PgPool, claim: &StepClaim, body: &str) -> Result<bool, sqlx::Error> {
    validate_json(body, super::types::MAX_PAYLOAD)?;
    let mut tx: Transaction<'_, Postgres> = pool.begin().await?;
    let locked = sqlx::query(
        "SELECT signal, claim_until FROM flow.step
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
    .fetch_optional(&mut *tx)
    .await?;
    let Some(locked) = locked else {
        tx.rollback().await?;
        return Ok(false);
    };
    let until: chrono::DateTime<chrono::Utc> = locked.try_get("claim_until")?;
    let now: chrono::DateTime<chrono::Utc> = sqlx::query("SELECT clock_timestamp() AS now")
        .fetch_one(&mut *tx)
        .await?
        .try_get("now")?;
    if until <= now || locked.try_get::<Option<String>, _>("signal")?.is_some() {
        tx.rollback().await?;
        return Ok(false);
    }
    let due = sqlx::query("SELECT 1 FROM flow.timer WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4 AND kind IN ('timeout','cancel_grace') AND due_at <= clock_timestamp()")
        .bind(claim.key.run_id).bind(claim.key.execution).bind(claim.key.firing).bind(claim.key.attempt)
        .fetch_optional(&mut *tx).await?;
    if due.is_some() {
        tx.rollback().await?;
        return Ok(false);
    }
    let row = sqlx::query(
        "UPDATE flow.step SET state = 'done', claimed_by = NULL, claim_until = NULL
         WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4
           AND state = 'running' AND claim_no = $5 AND claimed_by = $6
           AND signal IS NULL AND claim_until > clock_timestamp()
           AND NOT EXISTS (SELECT 1 FROM flow.timer t WHERE t.run_id=$1 AND t.execution=$2 AND t.firing=$3 AND t.attempt=$4 AND t.kind IN ('timeout','cancel_grace') AND t.due_at <= clock_timestamp())
         RETURNING execution, firing, attempt",
    )
    .bind(claim.key.run_id)
    .bind(claim.key.execution)
    .bind(claim.key.firing)
    .bind(claim.key.attempt)
    .bind(claim.claim_no)
    .bind(&claim.owner)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(_) = row else {
        tx.rollback().await?;
        return Ok(false);
    };
    let key = format!(
        "step:{}:{}:{}",
        claim.key.execution, claim.key.firing, claim.key.attempt
    );
    let inserted = enqueue_locked(&mut tx, claim.key.run_id, &key, body).await?;
    if !inserted {
        tx.rollback().await?;
        return Ok(false);
    }
    sqlx::query(
        "DELETE FROM flow.timer
         WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4
           AND kind IN ('timeout', 'cancel_grace')",
    )
    .bind(claim.key.run_id)
    .bind(claim.key.execution)
    .bind(claim.key.firing)
    .bind(claim.key.attempt)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(inserted)
}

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
    let mut tx = pool.begin().await?;
    let locked = sqlx::query("SELECT signal FROM flow.step WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4 AND state='running' AND claim_no=$5 AND claimed_by=$6 FOR UPDATE")
        .bind(claim.key.run_id).bind(claim.key.execution).bind(claim.key.firing).bind(claim.key.attempt).bind(claim.claim_no).bind(&claim.owner).fetch_optional(&mut *tx).await?;
    let Some(locked) = locked else {
        tx.rollback().await?;
        return Ok(false);
    };
    if locked.try_get::<Option<String>, _>("signal")?.as_deref() != Some(expected) {
        tx.rollback().await?;
        return Ok(false);
    }
    let done = sqlx::query("UPDATE flow.step SET state='done',claimed_by=NULL,claim_until=NULL WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4 AND state='running' AND claim_no=$5 AND claimed_by=$6 AND claim_until > clock_timestamp() AND NOT EXISTS (SELECT 1 FROM flow.timer t WHERE t.run_id=$1 AND t.execution=$2 AND t.firing=$3 AND t.attempt=$4 AND t.kind IN ('timeout','cancel_grace') AND t.due_at <= clock_timestamp()) RETURNING execution")
        .bind(claim.key.run_id).bind(claim.key.execution).bind(claim.key.firing).bind(claim.key.attempt).bind(claim.claim_no).bind(&claim.owner).fetch_optional(&mut *tx).await?;
    if done.is_none() {
        tx.rollback().await?;
        return Ok(false);
    }
    let body = format!(
        "{{\"class\":\"{}\",\"execution\":{},\"firing\":{},\"attempt\":{}}}",
        class, claim.key.execution, claim.key.firing, claim.key.attempt
    );
    let key = format!(
        "step:{}:{}:{}",
        claim.key.execution, claim.key.firing, claim.key.attempt
    );
    if !enqueue_locked(&mut tx, claim.key.run_id, &key, &body).await? {
        tx.rollback().await?;
        return Ok(false);
    }
    sqlx::query("DELETE FROM flow.timer WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4 AND kind IN ('timeout','cancel_grace')").bind(claim.key.run_id).bind(claim.key.execution).bind(claim.key.firing).bind(claim.key.attempt).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(true)
}
