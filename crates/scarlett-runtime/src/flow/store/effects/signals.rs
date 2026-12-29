use std::collections::HashSet;

use sqlx::{Postgres, Row, Transaction};

use super::super::types::{Lease, Save};

fn invalid(message: &str) -> sqlx::Error {
    sqlx::Error::Protocol(message.to_owned().into())
}

pub(super) async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    batch: &[(&Lease, &Save)],
) -> Result<(), sqlx::Error> {
    let total: usize = batch.iter().map(|(_, save)| save.signals.len()).sum();
    if total == 0 {
        return Ok(());
    }

    let mut runs = Vec::with_capacity(total);
    let mut executions = Vec::with_capacity(total);
    let mut firings = Vec::with_capacity(total);
    let mut attempts = Vec::with_capacity(total);
    let mut signals: Vec<String> = Vec::with_capacity(total);
    let mut keys = HashSet::with_capacity(total);

    for (lease, save) in batch {
        if lease.execution < 0 {
            return Err(invalid("invalid execution"));
        }
        for (firing, attempt, signal) in &save.signals {
            if *firing < 0 || *attempt < 0 || !matches!(signal.as_str(), "cancel" | "kill") {
                return Err(invalid("invalid step signal"));
            }
            if !keys.insert((lease.run_id, lease.execution, *firing, *attempt)) {
                return Err(invalid("duplicate step signal"));
            }
            runs.push(lease.run_id);
            executions.push(lease.execution);
            firings.push(*firing);
            attempts.push(*attempt);
            signals.push(signal.clone());
        }
    }

    let row = sqlx::query(
        "WITH input AS (
             SELECT *
             FROM unnest($1::uuid[], $2::int[], $3::bigint[], $4::int[], $5::text[])
             AS i(run_id, execution, firing, attempt, signal)
         ), updated AS (
             UPDATE flow.step AS s
             SET signal = CASE
                     WHEN s.signal = 'kill' OR i.signal = 'kill' THEN 'kill'
                     ELSE 'cancel'
                 END,
                 state = CASE WHEN s.state = 'queued' THEN 'dropped' ELSE s.state END
             FROM input AS i
             WHERE s.run_id = i.run_id
               AND s.execution = i.execution
               AND s.firing = i.firing
               AND s.attempt = i.attempt
               AND (
                   s.state IN ('queued', 'running')
                   OR (s.state = 'dropped' AND s.signal = 'cancel' AND i.signal = 'kill')
               )
             RETURNING s.run_id, s.execution, s.firing, s.attempt, s.state
         ), settled AS (
             SELECT i.run_id, i.execution, i.firing, i.attempt
             FROM input AS i
             JOIN flow.step AS s
               ON s.run_id = i.run_id
              AND s.execution = i.execution
              AND s.firing = i.firing
              AND s.attempt = i.attempt
              AND (
                  (s.state = 'done' AND s.queue = 'wait')
                  OR (s.state = 'dropped' AND s.signal IN ('cancel', 'kill'))
              )
              AND NOT EXISTS (
                  SELECT 1
                  FROM updated AS u
                  WHERE u.run_id = i.run_id
                    AND u.execution = i.execution
                    AND u.firing = i.firing
                    AND u.attempt = i.attempt
              )
         )
         SELECT (SELECT count(*) FROM input) AS expected,
                (SELECT count(*) FROM updated) + (SELECT count(*) FROM settled) AS changed",
    )
    .bind(&runs)
    .bind(&executions)
    .bind(&firings)
    .bind(&attempts)
    .bind(&signals)
    .fetch_one(&mut **tx)
    .await?;

    let expected: i64 = row.try_get("expected")?;
    let changed: i64 = row.try_get("changed")?;
    if expected != changed {
        return Err(invalid("step signal target missing or inactive"));
    }

    sqlx::query(
        "DELETE FROM flow.timer AS t
         USING unnest($1::uuid[], $2::int[], $3::bigint[], $4::int[]) AS i(run_id, execution, firing, attempt)
         WHERE t.run_id = i.run_id AND t.execution = i.execution
           AND t.firing = i.firing AND t.attempt = i.attempt
           AND EXISTS (
               SELECT 1 FROM flow.step s
               WHERE s.run_id = i.run_id AND s.execution = i.execution
                 AND s.firing = i.firing AND s.attempt = i.attempt
                 AND s.state = 'dropped'
           )",
    )
    .bind(&runs)
    .bind(&executions)
    .bind(&firings)
    .bind(&attempts)
    .execute(&mut **tx)
    .await?;

    Ok(())
}
