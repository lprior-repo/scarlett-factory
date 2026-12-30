use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

const MAX_ACQUIRE_ATTEMPTS: i32 = 5;

pub struct ScopeClaim {
    pub run_id: Uuid,
    pub execution: i32,
    pub scope: i32,
    pub instance: i32,
    pub machine: String,
    pub owner: String,
    pub claim_no: i64,
    pub state: String,
    pub sandbox_ref: Option<String>,
}

fn protocol(message: &str) -> sqlx::Error {
    sqlx::Error::Protocol(message.to_owned())
}

async fn available(tx: &mut Transaction<'_, Postgres>, machine: &str) -> Result<bool, sqlx::Error> {
    let live: Option<bool> = sqlx::query_scalar(
        "SELECT lost_at IS NULL FROM flow.machine WHERE machine = $1 FOR SHARE",
    )
    .bind(machine)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(live != Some(false))
}

async fn enqueue_acquisition(
    tx: &mut Transaction<'_, Postgres>,
    run_id: Uuid,
    execution: i32,
    scope: i32,
    instance: i32,
    machine: &str,
    sandbox_ref: Option<&str>,
) -> Result<bool, sqlx::Error> {
    #[derive(serde::Serialize)]
    struct Outcome<'a> {
        state: &'static str,
        scope: i32,
        execution: i32,
        instance: i32,
        machine: &'a str,
        sandbox_ref: Option<&'a str>,
    }

    let key = format!("scope:{execution}:{scope}:{instance}");
    let body = serde_json::to_string(&Outcome {
        state: if sandbox_ref.is_some() { "acquired" } else { "failed" },
        scope,
        execution,
        instance,
        machine,
        sandbox_ref,
    })
    .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
    super::inbox::enqueue_locked(tx, run_id, &key, &body).await
}

#[cfg(feature = "flow-engine")]
pub(in crate::flow) async fn reserve_pending(
    tx: &mut Transaction<'_, Postgres>,
    lease: &super::types::Lease,
    scopes: Vec<super::types::Scope>,
) -> Result<bool, sqlx::Error> {
    let save = super::types::Save { scopes, ..Default::default() };
    match super::effects::write(tx, lease, &save).await {
        Ok(()) => Ok(true),
        Err(sqlx::Error::Protocol(reason)) if reason == "scope acquisition conflict" => Ok(false),
        Err(error) => Err(error),
    }
}

pub async fn claim(
    pool: &PgPool,
    queue: &str,
    machine: &str,
    owner: &str,
    ttl_ms: i64,
) -> Result<Option<ScopeClaim>, sqlx::Error> {
    claim_for(pool, &[queue], machine, owner, ttl_ms, None).await
}

pub(crate) async fn claim_for(
    pool: &PgPool,
    queues: &[&str],
    machine: &str,
    owner: &str,
    ttl_ms: i64,
    version: Option<i32>,
) -> Result<Option<ScopeClaim>, sqlx::Error> {
    if queues.is_empty()
        || queues.contains(&"")
        || machine.is_empty()
        || owner.is_empty()
        || ttl_ms <= 0
    {
        return Err(protocol("invalid scope claim parameters"));
    }
    let mut tx = pool.begin().await?;
    if !available(&mut tx, machine).await? {
        tx.rollback().await?;
        return Ok(None);
    }
    let row = sqlx::query(
        "SELECT s.run_id, s.execution, s.scope, s.instance, s.machine, s.state,
                s.sandbox_ref, s.claim_no, s.acquire_attempts
         FROM flow.scope s
         WHERE (s.queue = ANY($1::text[]) OR
                ($3::integer IS NOT NULL AND s.state='releasing'
                 AND s.queue IN ('sandbox:model','sandbox:judge','sandbox:model:judge')))
           AND s.state IN ('acquiring', 'releasing')
           AND ($3::integer IS NULL OR EXISTS (
               SELECT 1 FROM flow.run v WHERE v.run_id = s.run_id AND v.shard = s.shard
                 AND v.shard >= 64 AND v.engine_version = $3
           ))
           AND (s.claim_until IS NULL OR s.claim_until <= statement_timestamp())
           AND ((s.state = 'releasing' AND s.machine = $2) OR
                (s.state = 'acquiring' AND EXISTS (
                    SELECT 1 FROM flow.run r WHERE r.run_id = s.run_id
                      AND r.execution = s.execution AND r.status = 'running'
                )))
         ORDER BY s.run_id, s.execution, s.scope, s.instance
         LIMIT 1 FOR NO KEY UPDATE OF s SKIP LOCKED",
    )
    .bind(queues)
    .bind(machine)
    .bind(version)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.rollback().await?;
        return Ok(None);
    };
    let run_id: Uuid = row.try_get("run_id")?;
    let execution: i32 = row.try_get("execution")?;
    let scope: i32 = row.try_get("scope")?;
    let instance: i32 = row.try_get("instance")?;
    let state: String = row.try_get("state")?;
    let old_claim: i64 = row.try_get("claim_no")?;
    if state == "acquiring" && row.try_get::<i32, _>("acquire_attempts")? >= MAX_ACQUIRE_ATTEMPTS {
        let changed = sqlx::query(
            "UPDATE flow.scope
             SET state = 'failed', claimed_by = NULL, claim_until = NULL,
                 machine = NULL, sandbox_ref = NULL
             WHERE run_id = $1 AND execution = $2 AND scope = $3 AND instance = $4
               AND state = 'acquiring' AND claim_no = $5
               AND (claim_until IS NULL OR claim_until <= clock_timestamp())",
        )
        .bind(run_id)
        .bind(execution)
        .bind(scope)
        .bind(instance)
        .bind(old_claim)
        .execute(&mut *tx)
        .await?;
        if changed.rows_affected() == 1 {
            let inserted = enqueue_acquisition(
                &mut tx,
                run_id,
                execution,
                scope,
                instance,
                row.try_get("machine")?,
                None,
            )
            .await?;
            if !inserted {
                return Err(protocol("scope failure inbox conflict"));
            }
        }
        tx.commit().await?;
        return Ok(None);
    }
    let claim_no = old_claim.checked_add(1).ok_or_else(|| protocol("scope claim overflow"))?;
    let changed = sqlx::query(
        "UPDATE flow.scope
         SET machine = $5, claimed_by = $6, claim_no = $7,
             acquire_attempts = acquire_attempts + CASE WHEN state = 'acquiring' THEN 1 ELSE 0 END,
             claim_until = clock_timestamp() + ($8::bigint * interval '1 millisecond')
         WHERE run_id = $1 AND execution = $2 AND scope = $3 AND instance = $4
           AND claim_no = $9 AND state = $10 AND (state = 'acquiring' OR machine = $5)
           AND (claim_until IS NULL OR claim_until <= clock_timestamp())",
    )
    .bind(run_id)
    .bind(execution)
    .bind(scope)
    .bind(instance)
    .bind(machine)
    .bind(owner)
    .bind(claim_no)
    .bind(ttl_ms)
    .bind(old_claim)
    .bind(&state)
    .execute(&mut *tx)
    .await?;
    if changed.rows_affected() != 1 {
        tx.rollback().await?;
        return Ok(None);
    }
    let claim = ScopeClaim {
        run_id,
        execution,
        scope,
        instance,
        machine: machine.to_owned(),
        owner: owner.to_owned(),
        claim_no,
        state,
        sandbox_ref: row.try_get("sandbox_ref")?,
    };
    tx.commit().await?;
    Ok(Some(claim))
}

async fn lock_current(
    tx: &mut Transaction<'_, Postgres>,
    claim: &ScopeClaim,
) -> Result<bool, sqlx::Error> {
    if claim.machine.is_empty() || claim.owner.is_empty() {
        return Err(protocol("invalid scope claim parameters"));
    }
    if !available(tx, &claim.machine).await? {
        return Ok(false);
    }
    sqlx::query_scalar(
        "WITH locked AS MATERIALIZED (
             SELECT claim_until FROM flow.scope s
             WHERE run_id = $1 AND execution = $2 AND scope = $3 AND instance = $4
               AND claim_no = $5 AND machine = $6 AND claimed_by = $7 AND state = $8
               AND claim_until > statement_timestamp()
               AND (state = 'releasing' OR (state = 'acquiring' AND EXISTS (
                   SELECT 1 FROM flow.run r WHERE r.run_id = s.run_id
                     AND r.execution = s.execution AND r.status = 'running'
               )))
             FOR NO KEY UPDATE OF s
         )
         SELECT EXISTS (SELECT 1 FROM locked WHERE claim_until > clock_timestamp())",
    )
    .bind(claim.run_id)
    .bind(claim.execution)
    .bind(claim.scope)
    .bind(claim.instance)
    .bind(claim.claim_no)
    .bind(&claim.machine)
    .bind(&claim.owner)
    .bind(&claim.state)
    .fetch_one(&mut **tx)
    .await
}

pub async fn current(pool: &PgPool, claim: &ScopeClaim) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let live = lock_current(&mut tx, claim).await?;
    tx.commit().await?;
    Ok(live)
}

pub async fn renew(pool: &PgPool, claim: &ScopeClaim, ttl_ms: i64) -> Result<bool, sqlx::Error> {
    if ttl_ms <= 0 {
        return Err(protocol("invalid scope claim parameters"));
    }
    let mut tx = pool.begin().await?;
    if !lock_current(&mut tx, claim).await? {
        tx.rollback().await?;
        return Ok(false);
    }
    let changed = sqlx::query(
        "UPDATE flow.scope
         SET claim_until = clock_timestamp() + ($9::bigint * interval '1 millisecond')
         WHERE run_id = $1 AND execution = $2 AND scope = $3 AND instance = $4
           AND claim_no = $5 AND machine = $6 AND claimed_by = $7 AND state = $8
           AND claim_until > clock_timestamp()",
    )
    .bind(claim.run_id)
    .bind(claim.execution)
    .bind(claim.scope)
    .bind(claim.instance)
    .bind(claim.claim_no)
    .bind(&claim.machine)
    .bind(&claim.owner)
    .bind(&claim.state)
    .bind(ttl_ms)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(changed.rows_affected() == 1)
}

pub async fn complete(
    pool: &PgPool,
    claim: &ScopeClaim,
    sandbox: Option<&str>,
) -> Result<bool, sqlx::Error> {
    if sandbox.is_some_and(|value| value.is_empty() || value.len() > 4096) {
        return Err(protocol("invalid sandbox reference"));
    }
    let next = match (claim.state.as_str(), sandbox) {
        ("acquiring", Some(_)) => "held",
        ("acquiring", None) => "failed",
        ("releasing", None) => "released",
        _ => return Ok(false),
    };
    let mut tx = pool.begin().await?;
    if !lock_current(&mut tx, claim).await? {
        tx.rollback().await?;
        return Ok(false);
    }
    let changed = sqlx::query(
        "UPDATE flow.scope
         SET state = $9, sandbox_ref = $10, claim_until = NULL, claimed_by = NULL
         WHERE run_id = $1 AND execution = $2 AND scope = $3 AND instance = $4
           AND claim_no = $5 AND machine = $6 AND claimed_by = $7 AND state = $8
           AND claim_until > clock_timestamp()",
    )
    .bind(claim.run_id)
    .bind(claim.execution)
    .bind(claim.scope)
    .bind(claim.instance)
    .bind(claim.claim_no)
    .bind(&claim.machine)
    .bind(&claim.owner)
    .bind(&claim.state)
    .bind(next)
    .bind(sandbox)
    .execute(&mut *tx)
    .await?;
    if changed.rows_affected() != 1 {
        tx.rollback().await?;
        return Ok(false);
    }
    if claim.state == "acquiring"
        && !enqueue_acquisition(
            &mut tx,
            claim.run_id,
            claim.execution,
            claim.scope,
            claim.instance,
            &claim.machine,
            sandbox,
        )
        .await?
    {
        tx.rollback().await?;
        return Ok(false);
    }
    tx.commit().await?;
    Ok(true)
}
