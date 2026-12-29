use sqlx::{PgPool, Row};

use super::{
    codec, effects, shard,
    types::{Lease, Save, ShardLease, StepKey},
};

pub async fn owed(pool: &PgPool, lease: &Lease, keys: &[StepKey]) -> Result<bool, sqlx::Error> {
    if keys.len() > 1000 {
        return Err(sqlx::Error::Protocol(
            "too many step keys".to_owned().into(),
        ));
    }
    if keys
        .iter()
        .any(|key| key.run_id != lease.run_id || key.execution != lease.execution)
    {
        return Err(sqlx::Error::Protocol(
            "step key does not belong to lease".to_owned().into(),
        ));
    }
    let mut tx = pool.begin().await?;
    let shard_lease = ShardLease {
        shard: lease.shard,
        lease_no: lease.lease_no,
        owner: lease.owner.clone(),
    };
    if !shard::fence(&mut tx, &shard_lease).await? {
        tx.rollback().await?;
        return Ok(false);
    }
    let run = sqlx::query(
        "SELECT status, shard, execution, next_seq, engine_version, graph_digest
         FROM flow.run WHERE run_id = $1",
    )
    .bind(lease.run_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(run) = run else {
        tx.rollback().await?;
        return Ok(false);
    };
    if run.try_get::<i16, _>("shard")? != lease.shard {
        tx.rollback().await?;
        return Err(sqlx::Error::Protocol(
            "lease shard is stale".to_owned().into(),
        ));
    }
    let execution = run.try_get::<i32, _>("execution")?;
    if execution != lease.execution {
        tx.rollback().await?;
        return Err(sqlx::Error::Protocol(
            "lease execution is stale".to_owned().into(),
        ));
    }
    let live = run.try_get::<String, _>("status")? == "running"
        && run.try_get::<i64, _>("next_seq")? == lease.next_seq
        && run.try_get::<i32, _>("engine_version")? == lease.version
        && run.try_get::<Vec<u8>, _>("graph_digest")? == lease.digest;
    if !live {
        tx.rollback().await?;
        return Ok(false);
    }

    let firings: Vec<i64> = keys.iter().map(|key| key.firing).collect();
    let attempts: Vec<i32> = keys.iter().map(|key| key.attempt).collect();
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
    .fetch_all(&mut *tx)
    .await?;
    let missing: Vec<StepKey> = rows
        .into_iter()
        .map(|row| StepKey {
            run_id: lease.run_id,
            execution: lease.execution,
            firing: row.get("firing"),
            attempt: row.get("attempt"),
        })
        .collect();
    if missing.is_empty() {
        tx.commit().await?;
        return Ok(true);
    }

    let evidence = serde_json::json!({
        "error": "missing_step",
        "steps": missing.iter().map(|key| serde_json::json!({
            "run_id": key.run_id,
            "execution": key.execution,
            "firing": key.firing,
            "attempt": key.attempt,
        })).collect::<Vec<_>>(),
    });
    let result = serde_json::to_string(&evidence)
        .map_err(|error| sqlx::Error::Protocol(error.to_string().into()))?;
    let packed = codec::pack(&result)?;
    effects::write(
        &mut tx,
        lease,
        &Save {
            finish: Some(("halted".to_owned(), result)),
            ..Save::default()
        },
    )
    .await?;
    let update = sqlx::query(
        "UPDATE flow.run SET status = 'halted', result = $2, finished_at = clock_timestamp()
         WHERE run_id = $1 AND shard = $3 AND status = 'running' AND execution = $4 AND next_seq = $5
           AND engine_version = $6 AND graph_digest = $7",
    )
    .bind(lease.run_id)
    .bind(packed)
    .bind(lease.shard)
    .bind(lease.execution)
    .bind(lease.next_seq)
    .bind(lease.version)
    .bind(&lease.digest)
    .execute(&mut *tx)
    .await?;
    if update.rows_affected() != 1 {
        tx.rollback().await?;
        return Ok(false);
    }
    if !shard::fence(&mut tx, &shard_lease).await? {
        tx.rollback().await?;
        return Ok(false);
    }
    tx.commit().await?;
    Ok(false)
}
