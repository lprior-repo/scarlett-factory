use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::shard;
use super::types::{ShardLease, StepKey};

pub async fn delays(
    pool: &PgPool,
    lease: &ShardLease,
    limit: usize,
) -> Result<Option<Vec<i64>>, sqlx::Error> {
    if limit == 0 {
        return Ok(Some(Vec::new()));
    }
    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
    let mut tx = pool.begin().await?;
    if !shard::fence(&mut tx, lease).await? {
        tx.rollback().await?;
        return Ok(None);
    }
    let rows = sqlx::query_scalar(
        "SELECT GREATEST(0.0, CEIL(EXTRACT(EPOCH FROM (t.due_at - statement_timestamp())) * 1000.0))::bigint
         FROM flow.timer t
         JOIN flow.run r ON r.run_id = t.run_id
         WHERE r.shard = t.shard AND isfinite(t.due_at)
           AND r.execution = t.execution
           AND r.shard = $1
           AND r.status IN ('running','waiting-budget')
           AND (t.stall_ms IS NULL OR (r.status = 'running' AND NOT EXISTS (SELECT 1 FROM flow.hold h WHERE h.run_id = r.run_id)))
         ORDER BY t.due_at, t.run_id, t.execution, t.firing, t.attempt, t.kind
         LIMIT $2",
    )
    .bind(lease.shard)
    .bind(limit)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Some(rows))
}

pub async fn due(
    pool: &PgPool,
    lease: &ShardLease,
    limit: i64,
) -> Result<Vec<(StepKey, String)>, sqlx::Error> {
    if limit <= 0 {
        return Ok(Vec::new());
    }
    assert!(limit > 0, "due requires a positive batch limit");
    let limit_usize = match usize::try_from(limit) {
        Ok(value) => value,
        Err(_) => return Ok(Vec::new()),
    };
    assert!(limit_usize > 0, "due requires a representable batch limit");
    let mut tx = pool.begin().await?;
    if !shard::fence(&mut tx, lease).await? {
        tx.rollback().await?;
        return Ok(Vec::new());
    }
    let rows = sqlx::query(
        "SELECT t.run_id, t.execution, t.firing, t.attempt, t.kind
         FROM flow.timer t
         JOIN flow.run r ON r.run_id = t.run_id
         WHERE r.shard = t.shard AND isfinite(t.due_at)
           AND r.execution = t.execution
           AND r.shard = $1
           AND r.status IN ('running','waiting-budget')
           AND (t.stall_ms IS NULL OR (r.status = 'running' AND NOT EXISTS (SELECT 1 FROM flow.hold h WHERE h.run_id = r.run_id)))
           AND t.due_at <= statement_timestamp()
           AND NOT (t.kind = 'timeout' AND EXISTS (
               SELECT 1 FROM flow.hold h JOIN flow.step s ON s.run_id = h.run_id
               WHERE h.run_id = t.run_id AND h.since < t.due_at
                 AND s.execution = t.execution AND s.firing = t.firing AND s.attempt = t.attempt
                 AND s.state = 'queued' AND s.queue <> 'wait'))
         ORDER BY t.due_at, t.run_id, t.execution, t.firing, t.attempt, t.kind
         LIMIT $2",
    )
    .bind(lease.shard)
    .bind(limit)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    assert!(
        rows.len() <= limit_usize,
        "due returned more rows than requested"
    );
    rows.into_iter()
        .map(|row| {
            Ok((
                StepKey {
                    run_id: row.try_get::<Uuid, _>("run_id")?,
                    execution: row.try_get("execution")?,
                    firing: row.try_get("firing")?,
                    attempt: row.try_get("attempt")?,
                },
                row.try_get("kind")?,
            ))
        })
        .collect()
}
