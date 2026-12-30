use sqlx::PgPool;

use super::inbox::enqueue_locked;
use super::types::{ShardLease, StepKey};

pub async fn answer(
    pool: &PgPool,
    project: &str,
    key: StepKey,
    body: &str,
) -> Result<bool, sqlx::Error> {
    let dedupe = format!("step:{}:{}:{}", key.execution, key.firing, key.attempt);
    resolve(pool, project, key, &dedupe, body, None).await
}

#[cfg(feature = "flow-engine")]
pub(crate) async fn deliver(
    pool: &PgPool,
    project: &str,
    key: StepKey,
    request_id: &str,
    body: &str,
) -> Result<bool, sqlx::Error> {
    let dedupe = format!("external:control:{}:{request_id}", key.execution);
    resolve(pool, project, key, &dedupe, body, None).await
}

#[cfg(feature = "flow-engine")]
pub(crate) async fn child(
    pool: &PgPool,
    project: &str,
    key: StepKey,
    body: &str,
    lease: &ShardLease,
) -> Result<bool, sqlx::Error> {
    let dedupe = format!("step:{}:{}:{}", key.execution, key.firing, key.attempt);
    resolve(pool, project, key, &dedupe, body, Some(lease)).await
}

async fn resolve(
    pool: &PgPool,
    project: &str,
    key: StepKey,
    dedupe: &str,
    body: &str,
    lease: Option<&ShardLease>,
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    if let Some(lease) = lease && !super::shard::fence(&mut tx, lease).await? {
        tx.rollback().await?;
        return Ok(false);
    }
    let pending = sqlx::query(
        "SELECT 1 FROM flow.step AS s
         JOIN flow.run AS r ON r.run_id = s.run_id
         WHERE s.run_id = $1 AND s.execution = $2 AND s.firing = $3 AND s.attempt = $4
           AND r.project_id = $5 AND r.status = 'running'
           AND r.execution = s.execution
           AND ($6::smallint IS NULL OR (r.shard = $6 AND s.shard = r.shard))
           AND s.state = 'queued' AND s.queue = 'wait'
           AND s.claimed_by IS NULL AND s.claim_until IS NULL AND s.local_lease IS NULL
         FOR UPDATE OF s",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .bind(project)
    .bind(lease.map(|value| value.shard))
    .fetch_optional(&mut *tx)
    .await?;
    if pending.is_none() {
        tx.rollback().await?;
        return Ok(false);
    }

    let answered = sqlx::query(
        "UPDATE flow.step s SET state = 'done', signal = NULL
         WHERE s.run_id = $1 AND s.execution = $2 AND s.firing = $3 AND s.attempt = $4
           AND s.state = 'queued' AND s.queue = 'wait'
           AND NOT EXISTS (
               SELECT 1 FROM flow.timer t
               WHERE t.run_id = s.run_id AND t.execution = s.execution
                 AND t.firing = s.firing AND t.attempt = s.attempt
                 AND t.kind IN ('timeout', 'cancel_grace')
                 AND t.due_at <= clock_timestamp()
           )
           AND NOT EXISTS (
               SELECT 1 FROM flow.inbox m
               WHERE m.run_id = s.run_id
                 AND m.dedupe_key = concat('control:', s.execution, ':', s.firing, ':', s.attempt)
           )",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .execute(&mut *tx)
    .await?;
    if answered.rows_affected() != 1 {
        tx.rollback().await?;
        return Ok(false);
    }

    let inserted = enqueue_locked(&mut tx, key.run_id, dedupe, body).await?;
    if !inserted {
        tx.rollback().await?;
        return Ok(false);
    }
    sqlx::query(
        "DELETE FROM flow.timer
         WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4
           AND kind IN ('timeout', 'cancel_grace')",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .execute(&mut *tx)
    .await?;
    if let Some(lease) = lease && !super::shard::fence(&mut tx, lease).await? {
        tx.rollback().await?;
        return Ok(false);
    }
    tx.commit().await?;
    Ok(true)
}
