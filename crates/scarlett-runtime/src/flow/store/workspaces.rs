use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

const MAX_ACQUIRE_ATTEMPTS: i32 = 5;
const MAX_TTL_MS: i64 = 30_000;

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
    assert!(!message.is_empty());
    assert!(message.len() <= 256);
    sqlx::Error::Protocol(message.to_owned())
}

fn validate_ttl(ttl_ms: i64) -> Result<(), sqlx::Error> {
    if ttl_ms <= 0 || ttl_ms > MAX_TTL_MS {
        return Err(protocol("invalid scope claim parameters"));
    }
    Ok(())
}

fn validate_claim_fields(machine: &str, owner: &str) -> Result<(), sqlx::Error> {
    if machine.is_empty() || machine.len() > 256 || owner.is_empty() {
        return Err(protocol("invalid scope claim parameters"));
    }
    Ok(())
}

fn validate_claim(claim: &ScopeClaim) -> Result<(), sqlx::Error> {
    validate_claim_fields(&claim.machine, &claim.owner)?;
    validate_sandbox_ref(claim.sandbox_ref.as_deref())?;
    if claim.execution < 0
        || claim.scope < 0
        || claim.instance < 0
        || claim.claim_no <= 0
        || !matches!(claim.state.as_str(), "acquiring" | "releasing")
    {
        return Err(protocol("invalid scope claim parameters"));
    }
    Ok(())
}

fn validate_queue_slice(queues: &[&str]) -> Result<(), sqlx::Error> {
    if queues.is_empty() || queues.len() > 64 || queues.iter().any(|queue| queue.is_empty()) {
        return Err(protocol("invalid scope queues"));
    }
    Ok(())
}

fn validate_sandbox_ref(sandbox: Option<&str>) -> Result<(), sqlx::Error> {
    if sandbox.is_some_and(|value| value.is_empty() || value.len() > 4096) {
        return Err(protocol("invalid sandbox reference"));
    }
    Ok(())
}

async fn available(tx: &mut Transaction<'_, Postgres>, machine: &str) -> Result<bool, sqlx::Error> {
    if machine.is_empty() || machine.len() > 256 {
        return Err(protocol("invalid scope machine"));
    }
    let live: Option<bool> =
        sqlx::query_scalar("SELECT lost_at IS NULL FROM flow.machine WHERE machine = $1 FOR SHARE")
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
    if machine.is_empty() || execution < 0 || scope < 0 || instance < 1 {
        return Err(protocol("invalid scope acquisition outcome"));
    }
    validate_sandbox_ref(sandbox_ref)?;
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
        state: if sandbox_ref.is_some() {
            "acquired"
        } else {
            "failed"
        },
        scope,
        execution,
        instance,
        machine,
        sandbox_ref,
    })
    .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
    super::inbox::enqueue_locked(tx, run_id, &key, &body).await
}

pub(in crate::flow) async fn reserve_pending(
    tx: &mut Transaction<'_, Postgres>,
    lease: &super::types::Lease,
    scopes: Vec<super::types::Scope>,
) -> Result<bool, sqlx::Error> {
    if scopes.is_empty() || scopes.len() > 1024 {
        return Err(protocol("invalid pending scopes"));
    }
    let save = super::types::Save {
        scopes,
        ..Default::default()
    };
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

fn validate_claim_for_args(
    queues: &[&str],
    machine: &str,
    owner: &str,
    ttl_ms: i64,
) -> Result<(), sqlx::Error> {
    validate_queue_slice(queues)?;
    validate_claim_fields(machine, owner)?;
    validate_ttl(ttl_ms)?;
    Ok(())
}

async fn fetch_claim_candidate(
    tx: &mut Transaction<'_, Postgres>,
    queues: &[&str],
    machine: &str,
    version: Option<i32>,
) -> Result<Option<sqlx::postgres::PgRow>, sqlx::Error> {
    assert!(!machine.is_empty());
    validate_queue_slice(queues)?;
    let row = sqlx::query(
        "SELECT s.run_id, s.execution, s.scope, s.instance, s.machine, s.state,
                s.sandbox_ref, s.claim_no, s.acquire_attempts
         FROM flow.scope s JOIN flow.run r USING (run_id, shard)
         JOIN flow.shard h USING (shard, engine_version)
         WHERE (s.queue = ANY($1::text[]) OR
                ($3::integer IS NOT NULL AND s.state='releasing'
                 AND s.queue IN ('sandbox:model','sandbox:judge','sandbox:model:judge')))
           AND s.state IN ('acquiring', 'releasing')
           AND ($3::integer IS NULL OR r.engine_version = $3)
           AND (s.claim_until IS NULL OR s.claim_until <= statement_timestamp())
           AND ((s.state = 'releasing' AND s.machine = $2) OR
                (s.state = 'acquiring' AND r.execution = s.execution AND r.status IN ('running','waiting-budget')))
         ORDER BY s.run_id, s.execution, s.scope, s.instance
         LIMIT 1 FOR NO KEY UPDATE OF s SKIP LOCKED",
    )
    .bind(queues)
    .bind(machine)
    .bind(version)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row)
}

async fn exhaust_acquiring(
    mut tx: Transaction<'_, Postgres>,
    run_id: Uuid,
    execution: i32,
    scope: i32,
    instance: i32,
    old_claim: i64,
    row_machine: String,
) -> Result<Option<ScopeClaim>, sqlx::Error> {
    assert!(!row_machine.is_empty());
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
    assert!(changed.rows_affected() <= 1);
    if changed.rows_affected() == 1 {
        let inserted = enqueue_acquisition(
            &mut tx,
            run_id,
            execution,
            scope,
            instance,
            &row_machine,
            None,
        )
        .await?;
        if !inserted {
            return Err(protocol("scope failure inbox conflict"));
        }
    }
    tx.commit().await?;
    Ok(None)
}

struct ClaimCandidate<'row> {
    run_id: Uuid,
    execution: i32,
    scope: i32,
    instance: i32,
    state: String,
    old_claim: i64,
    attempts: i32,
    row: &'row sqlx::postgres::PgRow,
}

fn decode_claim_candidate(row: &sqlx::postgres::PgRow) -> Result<ClaimCandidate<'_>, sqlx::Error> {
    Ok(ClaimCandidate {
        run_id: row.try_get("run_id")?,
        execution: row.try_get("execution")?,
        scope: row.try_get("scope")?,
        instance: row.try_get("instance")?,
        state: row.try_get("state")?,
        old_claim: row.try_get("claim_no")?,
        attempts: row.try_get("acquire_attempts")?,
        row,
    })
}

impl ClaimCandidate<'_> {
    fn validate(&self) -> Result<(), sqlx::Error> {
        if self.execution < 0
            || self.scope < 0
            || self.instance < 1
            || self.old_claim < 0
            || self.attempts < 0
            || !matches!(self.state.as_str(), "acquiring" | "releasing")
        {
            return Err(protocol("invalid stored scope claim"));
        }
        Ok(())
    }
}

async fn claim_exhausted(
    tx: sqlx::Transaction<'_, sqlx::Postgres>,
    candidate: ClaimCandidate<'_>,
) -> Result<Option<ScopeClaim>, sqlx::Error> {
    let row_machine: String = candidate.row.try_get("machine")?;
    if row_machine.is_empty() {
        return Err(protocol("invalid stored scope machine"));
    }
    exhaust_acquiring(
        tx,
        candidate.run_id,
        candidate.execution,
        candidate.scope,
        candidate.instance,
        candidate.old_claim,
        row_machine,
    )
    .await
}

async fn update_claim(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    candidate: &ClaimCandidate<'_>,
    machine: &str,
    owner: &str,
    ttl_ms: i64,
) -> Result<bool, sqlx::Error> {
    let claim_no = candidate
        .old_claim
        .checked_add(1)
        .ok_or_else(|| protocol("scope claim overflow"))?;
    assert!(claim_no > candidate.old_claim);
    assert!(claim_no > 0);
    let changed = sqlx::query(
        "UPDATE flow.scope
         SET machine = $5, claimed_by = $6, claim_no = $7,
             acquire_attempts = acquire_attempts + CASE WHEN state = 'acquiring' THEN 1 ELSE 0 END,
             claim_until = clock_timestamp() + ($8::bigint * interval '1 millisecond')
         WHERE run_id = $1 AND execution = $2 AND scope = $3 AND instance = $4
           AND claim_no = $9 AND state = $10 AND (state = 'acquiring' OR machine = $5)
           AND (claim_until IS NULL OR claim_until <= clock_timestamp())",
    )
    .bind(candidate.run_id)
    .bind(candidate.execution)
    .bind(candidate.scope)
    .bind(candidate.instance)
    .bind(machine)
    .bind(owner)
    .bind(claim_no)
    .bind(ttl_ms)
    .bind(candidate.old_claim)
    .bind(&candidate.state)
    .execute(&mut **tx)
    .await?;
    assert!(changed.rows_affected() <= 1);
    Ok(changed.rows_affected() == 1)
}

pub(crate) async fn claim_for(
    pool: &PgPool,
    queues: &[&str],
    machine: &str,
    owner: &str,
    ttl_ms: i64,
    version: Option<i32>,
) -> Result<Option<ScopeClaim>, sqlx::Error> {
    validate_claim_for_args(queues, machine, owner, ttl_ms)?;
    let mut tx = pool.begin().await?;
    if !available(&mut tx, machine).await? {
        tx.rollback().await?;
        return Ok(None);
    }
    let row = fetch_claim_candidate(&mut tx, queues, machine, version).await?;
    let Some(row) = row else {
        tx.rollback().await?;
        return Ok(None);
    };
    let candidate = decode_claim_candidate(&row)?;
    candidate.validate()?;
    if candidate.state == "acquiring" && candidate.attempts >= MAX_ACQUIRE_ATTEMPTS {
        return claim_exhausted(tx, candidate).await;
    }
    if !update_claim(&mut tx, &candidate, machine, owner, ttl_ms).await? {
        tx.rollback().await?;
        return Ok(None);
    }
    let claim_no = candidate
        .old_claim
        .checked_add(1)
        .ok_or_else(|| protocol("scope claim overflow"))?;
    let claim = ScopeClaim {
        run_id: candidate.run_id,
        execution: candidate.execution,
        scope: candidate.scope,
        instance: candidate.instance,
        machine: machine.to_owned(),
        owner: owner.to_owned(),
        claim_no,
        state: candidate.state,
        sandbox_ref: candidate.row.try_get("sandbox_ref")?,
    };
    validate_claim(&claim)?;
    tx.commit().await?;
    Ok(Some(claim))
}

async fn lock_current(
    tx: &mut Transaction<'_, Postgres>,
    claim: &ScopeClaim,
) -> Result<bool, sqlx::Error> {
    validate_claim(claim)?;
    if !available(tx, &claim.machine).await? {
        return Ok(false);
    }
    let live = sqlx::query_scalar(
        "WITH locked AS MATERIALIZED (
             SELECT claim_until FROM flow.scope s
             WHERE run_id = $1 AND execution = $2 AND scope = $3 AND instance = $4
               AND claim_no = $5 AND machine = $6 AND claimed_by = $7 AND state = $8
               AND claim_until > statement_timestamp()
               AND (state = 'releasing' OR (state = 'acquiring' AND EXISTS (
                   SELECT 1 FROM flow.run r WHERE r.run_id = s.run_id
                     AND r.execution = s.execution AND r.status IN ('running','waiting-budget')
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
    .await?;
    Ok(live)
}

pub async fn current(pool: &PgPool, claim: &ScopeClaim) -> Result<bool, sqlx::Error> {
    validate_claim(claim)?;
    let mut tx = pool.begin().await?;
    let live = lock_current(&mut tx, claim).await?;
    tx.commit().await?;
    Ok(live)
}

pub async fn renew(pool: &PgPool, claim: &ScopeClaim, ttl_ms: i64) -> Result<bool, sqlx::Error> {
    validate_claim(claim)?;
    validate_ttl(ttl_ms)?;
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
    assert!(changed.rows_affected() <= 1);

    tx.commit().await?;
    Ok(changed.rows_affected() == 1)
}

pub async fn complete(
    pool: &PgPool,
    claim: &ScopeClaim,
    sandbox: Option<&str>,
) -> Result<bool, sqlx::Error> {
    validate_claim(claim)?;
    validate_sandbox_ref(sandbox)?;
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
    assert!(changed.rows_affected() <= 1);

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
    assert!(matches!(
        (claim.state.as_str(), next),
        ("acquiring", "held" | "failed") | ("releasing", "released")
    ));
    tx.commit().await?;
    Ok(true)
}
