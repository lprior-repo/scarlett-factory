use sqlx::PgPool;

use super::inbox::enqueue_locked;
use super::types::StepKey;

pub async fn answer(
    pool: &PgPool,
    project: &str,
    key: StepKey,
    body: &str,
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let pending = sqlx::query_scalar::<_, bool>(
        "SELECT s.state = 'queued' AND s.queue = 'wait'
                AND s.claimed_by IS NULL AND s.claim_until IS NULL
         FROM flow.step AS s
         JOIN flow.run AS r ON r.run_id = s.run_id
         WHERE s.run_id = $1 AND s.execution = $2 AND s.firing = $3 AND s.attempt = $4
           AND r.project_id = $5 AND r.status = 'running'
           AND r.execution = s.execution
         FOR UPDATE OF s",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .bind(project)
    .fetch_optional(&mut *tx)
    .await?;
    if !matches!(pending, Some(true)) {
        tx.rollback().await?;
        return Ok(false);
    }

    let dedupe = format!("step:{}:{}:{}", key.execution, key.firing, key.attempt);
    let inserted = enqueue_locked(&mut tx, key.run_id, &dedupe, body).await?;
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
    sqlx::query(
        "UPDATE flow.step
         SET state = 'done', claimed_by = NULL, claim_until = NULL, signal = NULL
         WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4
           AND state = 'queued' AND queue = 'wait'",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(inserted)
}
