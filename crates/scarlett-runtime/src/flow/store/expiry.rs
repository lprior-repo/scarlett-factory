use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use super::inbox::enqueue_locked;
use super::types::Repeat;

fn failure_body(class: &str, execution: i32, firing: i64, attempt: i32) -> String {
    format!(
        "{{\"class\":\"{class}\",\"execution\":{execution},\"firing\":{firing},\"attempt\":{attempt}}}"
    )
}

async fn settle(
    tx: &mut Transaction<'_, Postgres>,
    run_id: Uuid,
    execution: i32,
    firing: i64,
    attempt: i32,
    class: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE flow.step
         SET state = 'done', claimed_by = NULL, claim_until = NULL
         WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4
           AND state = 'running' AND local_lease IS NULL",
    )
    .bind(run_id)
    .bind(execution)
    .bind(firing)
    .bind(attempt)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "DELETE FROM flow.timer
         WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4
           AND kind IN ('timeout', 'cancel_grace')",
    )
    .bind(run_id)
    .bind(execution)
    .bind(firing)
    .bind(attempt)
    .execute(&mut **tx)
    .await?;
    let key = format!("step:{execution}:{firing}:{attempt}");
    let inserted = enqueue_locked(
        tx,
        run_id,
        &key,
        &failure_body(class, execution, firing, attempt),
    )
    .await?;
    if !inserted {
        return Err(sqlx::Error::Protocol("expiry inbox conflict".into()));
    }
    Ok(())
}

pub async fn sweep(pool: &PgPool, limit: i64) -> Result<usize, sqlx::Error> {
    if limit <= 0 {
        return Ok(0);
    }
    let mut tx = pool.begin().await?;
    let mut handled = 0usize;
    while handled < limit as usize {
        let row = sqlx::query(
            "SELECT s.run_id, s.execution, s.firing, s.attempt, s.claim_no, s.signal, s.repeat
             FROM flow.step s
             JOIN flow.run r ON r.run_id = s.run_id AND r.execution = s.execution
             WHERE r.status = 'running' AND s.state = 'running'
               AND s.local_lease IS NULL
               AND s.claim_until <= statement_timestamp()
               AND NOT EXISTS (
                   SELECT 1 FROM flow.timer t
                   WHERE t.run_id = s.run_id AND t.execution = s.execution
                     AND t.firing = s.firing AND t.attempt = s.attempt
                     AND t.kind IN ('timeout', 'cancel_grace') AND t.due_at <= statement_timestamp()
               )
             ORDER BY s.claim_until, s.created_at, s.run_id, s.execution, s.firing, s.attempt
             LIMIT 1
             FOR UPDATE OF s SKIP LOCKED",
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some(row) = row else { break };
        let run_id: Uuid = row.try_get("run_id")?;
        let execution: i32 = row.try_get("execution")?;
        let firing: i64 = row.try_get("firing")?;
        let attempt: i32 = row.try_get("attempt")?;
        let signal: Option<String> = row.try_get("signal")?;
        let claim_no: i64 = row.try_get("claim_no")?;
        let timeout_due = sqlx::query(
            "SELECT 1 FROM flow.timer
             WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4
               AND kind IN ('timeout', 'cancel_grace') AND due_at <= clock_timestamp()
             LIMIT 1",
        )
        .bind(run_id)
        .bind(execution)
        .bind(firing)
        .bind(attempt)
        .fetch_optional(&mut *tx)
        .await?
        .is_some();
        if timeout_due {
            tx.commit().await?;
            return Ok(handled);
        }
        let class = match signal.as_deref() {
            Some("cancel") => Some("cancelled"),
            Some("kill") => Some("killed"),
            _ => None,
        };
        if let Some(class) = class {
            settle(&mut tx, run_id, execution, firing, attempt, class).await?;
        } else {
            let repeat = Repeat::parse(&row.try_get::<String, _>("repeat")?)?;
            if repeat == Repeat::Never {
                settle(&mut tx, run_id, execution, firing, attempt, "uncertain").await?;
            } else if claim_no >= 5 {
                settle(&mut tx, run_id, execution, firing, attempt, "worker_lost").await?;
            } else {
                sqlx::query(
                    "UPDATE flow.step
                     SET state = 'queued', claimed_by = NULL, claim_until = NULL
                     WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4
                       AND state = 'running' AND local_lease IS NULL",
                )
                .bind(run_id)
                .bind(execution)
                .bind(firing)
                .bind(attempt)
                .execute(&mut *tx)
                .await?;
            }
        }
        handled += 1;
    }
    tx.commit().await?;
    Ok(handled)
}
