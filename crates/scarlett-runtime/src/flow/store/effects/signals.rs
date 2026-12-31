use std::collections::HashSet;

use sqlx::{Postgres, Transaction};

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
    let mut signals = Vec::with_capacity(total);
    let mut closing = Vec::new();
    let mut keys = HashSet::with_capacity(total);

    for (lease, save) in batch {
        if lease.execution < 0 {
            return Err(invalid("invalid execution"));
        }
        if save.finish.is_some() || save.restart.is_some() {
            closing.push(lease.run_id);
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
            signals.push(signal.as_str());
        }
    }

    let targets = sqlx::query_as::<_, (uuid::Uuid, i32, i64, i32, Option<bool>)>(
        "WITH locked AS MATERIALIZED (
             SELECT s.run_id, s.execution, s.firing, s.attempt, s.state,
                    CASE WHEN s.signal = 'kill' OR i.signal = 'kill' THEN 'kill'
                         ELSE 'cancel' END AS signal
             FROM unnest($1::uuid[], $2::int[], $3::bigint[], $4::int[], $5::text[])
                  AS i(run_id, execution, firing, attempt, signal)
             JOIN flow.step s USING (run_id, execution, firing, attempt)
             WHERE s.state IN ('queued', 'running', 'done')
                OR (s.state = 'dropped' AND s.signal IN ('cancel', 'kill'))
             ORDER BY s.run_id, s.execution, s.firing, s.attempt
             FOR UPDATE OF s
         ), updated AS (
             UPDATE flow.step s
             SET signal = l.signal,
                 state = CASE WHEN l.state = 'queued' THEN 'dropped' ELSE l.state END
             FROM locked l
             WHERE s.run_id = l.run_id AND s.execution = l.execution
               AND s.firing = l.firing AND s.attempt = l.attempt
               AND l.state <> 'done'
               AND (l.state = 'queued' OR s.signal IS DISTINCT FROM l.signal)
             RETURNING s.run_id, s.execution, s.firing, s.attempt, s.state
         ), cleared AS (
             DELETE FROM flow.timer t USING updated u
             WHERE u.state = 'dropped'
               AND t.run_id = u.run_id AND t.execution = u.execution
               AND t.firing = u.firing AND t.attempt = u.attempt
         )
         SELECT l.run_id, l.execution, l.firing, l.attempt,
                CASE WHEN l.state = 'queued' AND l.run_id <> ALL($6::uuid[])
                     THEN l.signal = 'kill' END
         FROM locked l
         WHERE l.state <> 'queued' OR NOT EXISTS (
             SELECT 1 FROM flow.inbox m
             WHERE m.run_id = l.run_id
               AND m.dedupe_key = concat('step:', l.execution, ':', l.firing, ':', l.attempt)
         )",
    )
    .bind(&runs)
    .bind(&executions)
    .bind(&firings)
    .bind(&attempts)
    .bind(&signals)
    .bind(&closing)
    .fetch_all(&mut **tx)
    .await?;
    if targets.len() != total {
        return Err(invalid("step signal target missing or inactive"));
    }

    for (run, execution, firing, attempt, killed) in targets {
        let Some(killed) = killed else { continue };
        let class = if killed { "killed" } else { "cancelled" };
        let key = format!("control:{execution}:{firing}:{attempt}");
        let body = format!(
            "{{\"class\":\"{class}\",\"execution\":{execution},\"firing\":{firing},\"attempt\":{attempt}}}"
        );
        if !super::super::inbox::enqueue_locked(tx, run, &key, &body).await? {
            let existing = sqlx::query_scalar::<_, Vec<u8>>(
                "SELECT body FROM flow.inbox WHERE run_id = $1 AND dedupe_key = $2",
            )
            .bind(run)
            .bind(key)
            .fetch_one(&mut **tx)
            .await?;
            if existing != super::super::codec::pack(&body)? {
                return Err(invalid("inbox dedupe collision"));
            }
        }
    }

    Ok(())
}
