use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

pub struct ScopeClaim {
    pub run_id: Uuid,
    pub execution: i32,
    pub scope: i32,
    pub machine: String,
    pub owner: String,
    pub claim_no: i64,
    pub state: String,
    pub sandbox_ref: Option<String>,
}

pub async fn claim(
    pool: &PgPool,
    queue: &str,
    machine: &str,
    owner: &str,
    ttl_ms: i64,
) -> Result<Option<ScopeClaim>, sqlx::Error> {
    if queue.is_empty() || machine.is_empty() || owner.is_empty() || ttl_ms <= 0 {
        return Err(sqlx::Error::Protocol(
            "invalid scope claim parameters".into(),
        ));
    }
    let mut tx = pool.begin().await?;
    let row = sqlx::query(
        "SELECT run_id, execution, scope, machine, state, sandbox_ref, claim_no
         FROM flow.scope
         WHERE queue = $1 AND state IN ('acquiring','releasing')
           AND (claim_until IS NULL OR claim_until <= statement_timestamp())
           AND (state = 'acquiring' OR machine = $2)
         ORDER BY run_id, execution, scope LIMIT 1 FOR NO KEY UPDATE SKIP LOCKED",
    )
    .bind(queue)
    .bind(machine)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.commit().await?;
        return Ok(None);
    };
    let run_id: Uuid = row.try_get("run_id")?;
    let execution: i32 = row.try_get("execution")?;
    let scope: i32 = row.try_get("scope")?;
    let state: String = row.try_get("state")?;
    let old_machine: Option<String> = row.try_get("machine")?;
    let valid = sqlx::query_scalar::<_, bool>("SELECT claim_until IS NULL OR claim_until <= clock_timestamp() FROM flow.scope WHERE run_id=$1 AND execution=$2 AND scope=$3")
        .bind(run_id).bind(execution).bind(scope).fetch_one(&mut *tx).await?;
    if !valid || (state == "releasing" && old_machine.as_deref() != Some(machine)) {
        tx.rollback().await?;
        return Ok(None);
    }
    let next_machine = if state == "releasing" {
        old_machine.clone().unwrap_or_default()
    } else {
        machine.to_owned()
    };
    let old_claim: i64 = row.try_get("claim_no")?;
    let claim_no = old_claim + 1;
    sqlx::query("UPDATE flow.scope SET machine=$4, claimed_by=$5, claim_no=$6, claim_until=clock_timestamp()+($7::bigint * interval '1 millisecond') WHERE run_id=$1 AND execution=$2 AND scope=$3")
        .bind(run_id).bind(execution).bind(scope).bind(&next_machine).bind(owner).bind(claim_no).bind(ttl_ms).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Some(ScopeClaim {
        run_id,
        execution,
        scope,
        machine: next_machine,
        owner: owner.to_owned(),
        claim_no,
        state,
        sandbox_ref: row.try_get("sandbox_ref")?,
    }))
}

pub async fn renew(pool: &PgPool, claim: &ScopeClaim, ttl_ms: i64) -> Result<bool, sqlx::Error> {
    if claim.machine.is_empty() || claim.owner.is_empty() || ttl_ms <= 0 {
        return Err(sqlx::Error::Protocol(
            "invalid scope claim parameters".into(),
        ));
    }
    let mut tx = pool.begin().await?;
    let row = sqlx::query("SELECT state FROM flow.scope WHERE run_id=$1 AND execution=$2 AND scope=$3 AND claim_no=$4 AND machine=$5 AND claimed_by=$6 AND state IN ('acquiring','held','releasing') FOR NO KEY UPDATE")
        .bind(claim.run_id).bind(claim.execution).bind(claim.scope).bind(claim.claim_no).bind(&claim.machine).bind(&claim.owner).fetch_optional(&mut *tx).await?;
    if row.is_none() {
        tx.rollback().await?;
        return Ok(false);
    }
    let live: bool = sqlx::query_scalar("SELECT claim_until IS NOT NULL AND claim_until > clock_timestamp() FROM flow.scope WHERE run_id=$1 AND execution=$2 AND scope=$3")
        .bind(claim.run_id).bind(claim.execution).bind(claim.scope).fetch_one(&mut *tx).await?;
    if !live {
        tx.rollback().await?;
        return Ok(false);
    }
    let result = sqlx::query("UPDATE flow.scope SET claim_until=clock_timestamp()+($7::bigint * interval '1 millisecond') WHERE run_id=$1 AND execution=$2 AND scope=$3 AND claim_no=$4 AND machine=$5 AND claimed_by=$6 AND state IN ('acquiring','held','releasing') AND claim_until IS NOT NULL AND claim_until > clock_timestamp()")
        .bind(claim.run_id).bind(claim.execution).bind(claim.scope).bind(claim.claim_no).bind(&claim.machine).bind(&claim.owner).bind(ttl_ms).execute(&mut *tx).await?;
    if result.rows_affected() != 1 {
        tx.rollback().await?;
        return Ok(false);
    }
    tx.commit().await?;
    Ok(true)
}

pub async fn complete(
    pool: &PgPool,
    claim: &ScopeClaim,
    sandbox: Option<&str>,
) -> Result<bool, sqlx::Error> {
    if claim.machine.is_empty() || claim.owner.is_empty() {
        return Err(sqlx::Error::Protocol(
            "invalid scope claim parameters".into(),
        ));
    }
    if sandbox.is_some_and(|value| value.is_empty() || value.len() > 4096) {
        return Err(sqlx::Error::Protocol("invalid sandbox reference".into()));
    }
    let mut tx: Transaction<'_, Postgres> = pool.begin().await?;
    let row = sqlx::query("SELECT state FROM flow.scope WHERE run_id=$1 AND execution=$2 AND scope=$3 AND claim_no=$4 AND machine=$5 AND claimed_by=$6 AND claim_until IS NOT NULL AND claim_until > clock_timestamp() FOR NO KEY UPDATE")
        .bind(claim.run_id).bind(claim.execution).bind(claim.scope).bind(claim.claim_no).bind(&claim.machine).bind(&claim.owner).fetch_optional(&mut *tx).await?;
    let Some(row) = row else {
        tx.rollback().await?;
        return Ok(false);
    };
    let state: String = row.try_get("state")?;
    let live: bool = sqlx::query_scalar("SELECT claim_until IS NOT NULL AND claim_until > clock_timestamp() FROM flow.scope WHERE run_id=$1 AND execution=$2 AND scope=$3")
        .bind(claim.run_id).bind(claim.execution).bind(claim.scope).fetch_one(&mut *tx).await?;
    if !live {
        tx.rollback().await?;
        return Ok(false);
    }
    let (next, reference) = match (state.as_str(), sandbox) {
        ("acquiring", Some(v)) => ("held", Some(v)),
        ("acquiring", None) => ("failed", None),
        ("releasing", None) => ("released", None),
        _ => {
            tx.rollback().await?;
            return Ok(false);
        }
    };
    let changed = sqlx::query("UPDATE flow.scope SET state=$7, sandbox_ref=$8, claim_until=NULL, claimed_by=NULL WHERE run_id=$1 AND execution=$2 AND scope=$3 AND claim_no=$4 AND machine=$5 AND claimed_by=$6 AND claim_until IS NOT NULL AND claim_until > clock_timestamp()")
        .bind(claim.run_id).bind(claim.execution).bind(claim.scope).bind(claim.claim_no).bind(&claim.machine).bind(&claim.owner).bind(next).bind(reference).execute(&mut *tx).await?.rows_affected() == 1;
    if changed && state == "acquiring" {
        let key = format!(
            "scope:{}:{}:{}",
            claim.execution, claim.scope, claim.claim_no
        );
        let outcome = if sandbox.is_some() {
            "acquired"
        } else {
            "failed"
        };
        let body = format!("{{\"state\":\"{outcome}\"}}");
        super::inbox::enqueue_locked(&mut tx, claim.run_id, &key, &body).await?;
    }
    tx.commit().await?;
    Ok(changed)
}
