use sqlx::{PgPool, Row};

use super::{inbox::enqueue_locked, shard, types::ShardLease};

fn failure_body(class: &str, execution: i32, firing: i64, attempt: i32) -> String {
    format!(
        "{{\"class\":\"{class}\",\"execution\":{execution},\"firing\":{firing},\"attempt\":{attempt}}}"
    )
}

pub async fn recover(pool: &PgPool, lease: &ShardLease, limit: i64) -> Result<u64, sqlx::Error> {
    if lease.owner.is_empty() || lease.lease_no <= 0 || !(0..64).contains(&lease.shard) {
        return Err(sqlx::Error::Protocol("invalid shard lease".into()));
    }
    if limit <= 0 {
        return Ok(0);
    }

    let mut tx = pool.begin().await?;
    if !shard::fence(&mut tx, lease).await? {
        tx.rollback().await?;
        return Ok(0);
    }

    let rows = sqlx::query(
        "WITH candidates AS (
             SELECT run_id, execution, firing, attempt
             FROM flow.step
             WHERE shard = $1 AND state = 'running'
               AND local_lease IS NOT NULL AND local_lease < $2
               AND NOT EXISTS (
                   SELECT 1 FROM flow.timer t
                   WHERE t.run_id = flow.step.run_id
                     AND t.execution = flow.step.execution
                     AND t.firing = flow.step.firing
                     AND t.attempt = flow.step.attempt
                     AND t.kind IN ('timeout', 'cancel_grace')
                     AND t.due_at <= statement_timestamp()
               )
             ORDER BY created_at, run_id, execution, firing, attempt
             LIMIT $3
             FOR UPDATE SKIP LOCKED
         )
         UPDATE flow.step AS s
         SET state = CASE
                 WHEN s.signal IS NOT NULL OR s.repeat = 'never' OR s.claim_no >= 5
                     THEN 'done'
                 ELSE 'queued'
             END,
             claimed_by = NULL,
             claim_until = NULL,
             local_lease = NULL
         FROM candidates AS c
         WHERE s.run_id = c.run_id AND s.execution = c.execution
           AND s.firing = c.firing AND s.attempt = c.attempt
           AND NOT EXISTS (
               SELECT 1 FROM flow.timer t
               WHERE t.run_id = s.run_id
                 AND t.execution = s.execution
                 AND t.firing = s.firing
                 AND t.attempt = s.attempt
                 AND t.kind IN ('timeout', 'cancel_grace')
                 AND t.due_at <= clock_timestamp()
           )
         RETURNING s.run_id, s.execution, s.firing, s.attempt, s.state,
                   s.signal, s.repeat, s.shard",
    )
    .bind(lease.shard)
    .bind(lease.lease_no)
    .bind(limit)
    .fetch_all(&mut *tx)
    .await?;

    for row in &rows {
        if row.try_get::<String, _>("state")? != "done" {
            continue;
        }
        let run_id = row.try_get("run_id")?;
        let execution: i32 = row.try_get("execution")?;
        let firing: i64 = row.try_get("firing")?;
        let attempt: i32 = row.try_get("attempt")?;
        let signal: Option<String> = row.try_get("signal")?;
        let repeat: String = row.try_get("repeat")?;
        let class = match signal.as_deref() {
            Some("cancel") => "cancelled",
            Some("kill") => "killed",
            _ if repeat == "never" => "uncertain",
            _ => "worker_lost",
        };
        let body = failure_body(class, execution, firing, attempt);
        let key = format!("step:{execution}:{firing}:{attempt}");
        enqueue_locked(&mut tx, run_id, &key, &body).await?;
        sqlx::query(
            "DELETE FROM flow.timer
              WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4
                AND kind IN ('timeout', 'cancel_grace')",
        )
        .bind(run_id)
        .bind(execution)
        .bind(firing)
        .bind(attempt)
        .execute(&mut *tx)
        .await?;
    }

    let count = rows.len() as u64;
    tx.commit().await?;
    Ok(count)
}
