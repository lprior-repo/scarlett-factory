use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::shard;
use super::types::{ShardLease, StepKey};

pub async fn due(
    pool: &PgPool,
    lease: &ShardLease,
    limit: i64,
) -> Result<Vec<(StepKey, String)>, sqlx::Error> {
    if limit <= 0 {
        return Ok(Vec::new());
    }
    let mut tx = pool.begin().await?;
    if !shard::fence(&mut tx, lease).await? {
        tx.rollback().await?;
        return Ok(Vec::new());
    }
    let rows = sqlx::query(
        "SELECT t.run_id, t.execution, t.firing, t.attempt, t.kind
         FROM flow.timer t
         JOIN flow.run r ON r.run_id = t.run_id
         WHERE r.shard = t.shard
           AND r.execution = t.execution
           AND r.shard = $1
           AND r.status = 'running'
           AND t.due_at <= statement_timestamp()
         ORDER BY t.due_at, t.run_id, t.execution, t.firing, t.attempt, t.kind
         LIMIT $2",
    )
    .bind(lease.shard)
    .bind(limit)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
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
