use sqlx::{PgPool, Row};

use super::{
    group, shard,
    types::{Lease, ShardLease, StepKey},
};

const MAX_KEYS: usize = 1000;

fn validate_keys(lease: &Lease, keys: &[StepKey]) -> Result<(), sqlx::Error> {
    let count = keys.len();
    if lease.next_seq < 0 || lease.execution < 0 || lease.version < 0 {
        return Err(sqlx::Error::Protocol("invalid lease bounds".to_owned()));
    }
    if count > MAX_KEYS {
        return Err(sqlx::Error::Protocol(
            "too many step keys".to_owned().into(),
        ));
    }
    let mut index = 0;
    while index < count {
        let Some(key) = keys.get(index) else {
            return Err(sqlx::Error::Protocol("step key vanished".to_owned().into()));
        };
        if key.run_id != lease.run_id || key.execution != lease.execution {
            return Err(sqlx::Error::Protocol(
                "step key does not belong to lease".to_owned().into(),
            ));
        }
        index += 1;
    }
    Ok(())
}

fn make_shard_lease(lease: &Lease) -> ShardLease {
    ShardLease {
        shard: lease.shard,
        lease_no: lease.lease_no,
        owner: lease.owner.clone(),
    }
}

async fn fetch_run(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    lease: &Lease,
) -> Result<Option<sqlx::postgres::PgRow>, sqlx::Error> {
    sqlx::query(
        "SELECT status, shard, execution, next_seq, engine_version, graph_digest
         FROM flow.run WHERE run_id = $1",
    )
    .bind(lease.run_id)
    .fetch_optional(&mut **tx)
    .await
}

fn check_live(lease: &Lease, run: &sqlx::postgres::PgRow) -> Result<bool, sqlx::Error> {
    let shard_value = run.try_get::<i16, _>("shard")?;
    if shard_value != lease.shard {
        return Err(sqlx::Error::Protocol(
            "lease shard is stale".to_owned().into(),
        ));
    }
    let execution = run.try_get::<i32, _>("execution")?;
    if execution != lease.execution {
        return Err(sqlx::Error::Protocol(
            "lease execution is stale".to_owned().into(),
        ));
    }
    let status: String = run.try_get("status")?;
    let next_seq: i64 = run.try_get("next_seq")?;
    let engine_version: i32 = run.try_get("engine_version")?;
    let graph_digest: Vec<u8> = run.try_get("graph_digest")?;
    if next_seq < 0 || engine_version < 0 || graph_digest.len() != 32 {
        return Err(sqlx::Error::Protocol("invalid run bounds".to_owned()));
    }
    Ok(status == "running"
        && next_seq == lease.next_seq
        && engine_version == lease.version
        && graph_digest == lease.digest)
}

async fn fetch_missing(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    lease: &Lease,
    firings: &[i64],
    attempts: &[i32],
) -> Result<Vec<StepKey>, sqlx::Error> {
    if firings.len() != attempts.len() || firings.len() > MAX_KEYS {
        return Err(sqlx::Error::Protocol("invalid step key arrays".to_owned()));
    }
    let rows = sqlx::query(
        "SELECT input.firing, input.attempt
         FROM unnest($1::bigint[], $2::integer[]) WITH ORDINALITY AS input(firing, attempt, ord)
         WHERE NOT EXISTS (
             SELECT 1 FROM flow.step s
             WHERE s.run_id = $3 AND s.execution = $4
               AND s.firing = input.firing AND s.attempt = input.attempt)
         ORDER BY input.ord",
    )
    .bind(firings)
    .bind(attempts)
    .bind(lease.run_id)
    .bind(lease.execution)
    .fetch_all(&mut **tx)
    .await?;
    let mut missing = Vec::new();
    let mut index = 0;
    while index < rows.len() {
        let Some(row) = rows.get(index) else { break };
        let firing: i64 = row.try_get("firing")?;
        let attempt: i32 = row.try_get("attempt")?;
        missing.push(StepKey {
            run_id: lease.run_id,
            execution: lease.execution,
            firing,
            attempt,
        });
        index += 1;
    }
    if missing.len() > firings.len() {
        return Err(sqlx::Error::Protocol(
            "invalid missing step count".to_owned(),
        ));
    }
    Ok(missing)
}

fn evidence_json(missing: &[StepKey]) -> Result<String, sqlx::Error> {
    if missing.is_empty() || missing.len() > MAX_KEYS {
        return Err(sqlx::Error::Protocol(
            "invalid missing step count".to_owned(),
        ));
    }
    let steps: Vec<serde_json::Value> = missing
        .iter()
        .map(|key| {
            serde_json::json!({
                "run_id": key.run_id,
                "execution": key.execution,
                "firing": key.firing,
                "attempt": key.attempt,
            })
        })
        .collect();
    let evidence = serde_json::json!({
        "error": "missing_step",
        "steps": steps,
    });
    serde_json::to_string(&evidence)
        .map_err(|error| sqlx::Error::Protocol(error.to_string().into()))
}

pub async fn owed(pool: &PgPool, lease: &Lease, keys: &[StepKey]) -> Result<bool, sqlx::Error> {
    validate_keys(lease, keys)?;
    let mut tx = pool.begin().await?;
    let shard_lease = make_shard_lease(lease);
    if !shard::fence(&mut tx, &shard_lease).await? {
        tx.rollback().await?;
        return Ok(false);
    }
    let Some(run) = fetch_run(&mut tx, lease).await? else {
        tx.rollback().await?;
        return Ok(false);
    };
    if !check_live(lease, &run)? {
        tx.rollback().await?;
        return Ok(false);
    }
    let firings: Vec<i64> = keys.iter().map(|key| key.firing).collect();
    let attempts: Vec<i32> = keys.iter().map(|key| key.attempt).collect();
    let missing = fetch_missing(&mut tx, lease, &firings, &attempts).await?;
    if missing.is_empty() {
        tx.commit().await?;
        return Ok(true);
    }
    let result = evidence_json(&missing)?;
    group::halt_locked(tx, lease, shard_lease, result).await?;
    Ok(false)
}
