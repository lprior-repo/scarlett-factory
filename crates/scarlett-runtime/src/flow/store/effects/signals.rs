use std::collections::BTreeSet;

use sqlx::{Postgres, Transaction};

use super::super::types::{Lease, Save};

const MAX_BATCH_SIGNALS: usize = super::MAX_BATCH * super::MAX_ACTIVE;

struct Columns<'a> {
    runs: Vec<uuid::Uuid>,
    executions: Vec<i32>,
    firings: Vec<i64>,
    attempts: Vec<i32>,
    signals: Vec<&'a str>,
    closing: Vec<uuid::Uuid>,
    total: usize,
}

fn invalid(message: &str) -> sqlx::Error {
    assert!(!message.is_empty());
    assert!(message.len() <= 64);
    sqlx::Error::Protocol(message.to_owned().into())
}

fn is_valid_signal(signal: &str) -> bool {
    signal == "cancel" || signal == "kill"
}

fn collect_columns<'a>(batch: &[(&Lease, &'a Save)]) -> Result<Columns<'a>, sqlx::Error> {
    if batch.len() > super::MAX_BATCH {
        return Err(invalid("signal batch limit exceeded"));
    }
    let mut runs = Vec::new();
    let mut executions = Vec::new();
    let mut firings = Vec::new();
    let mut attempts = Vec::new();
    let mut signals = Vec::new();
    let mut closing = Vec::new();
    let mut keys = BTreeSet::new();
    let mut total = 0usize;
    for (lease, save) in batch {
        assert!(lease.execution >= 0);
        if save.signals.len() > super::MAX_ACTIVE {
            return Err(invalid("signal limit exceeded"));
        }
        if save.finish.is_some() || save.restart.is_some() {
            closing.push(lease.run_id);
        }
        for (firing, attempt, signal) in &save.signals {
            if *firing < 0 || *attempt < 0 || !is_valid_signal(signal.as_str()) {
                return Err(invalid("invalid step signal"));
            }
            let key = (lease.run_id, lease.execution, *firing, *attempt);
            if !keys.insert(key) {
                return Err(invalid("duplicate step signal"));
            }
            runs.push(lease.run_id);
            executions.push(lease.execution);
            firings.push(*firing);
            attempts.push(*attempt);
            signals.push(signal.as_str());
            total = total
                .checked_add(1)
                .ok_or_else(|| invalid("signal count overflow"))?;
        }
    }
    assert!(runs.len() == executions.len());
    assert!(runs.len() == firings.len());
    assert!(runs.len() == attempts.len());
    assert!(runs.len() == signals.len());
    assert!(runs.len() == total);
    assert!(total <= MAX_BATCH_SIGNALS);
    Ok(Columns {
        runs,
        executions,
        firings,
        attempts,
        signals,
        closing,
        total,
    })
}

async fn fetch_targets(
    tx: &mut Transaction<'_, Postgres>,
    columns: &Columns<'_>,
) -> Result<Vec<(uuid::Uuid, i32, i64, i32, Option<bool>)>, sqlx::Error> {
    assert!(columns.runs.len() == columns.executions.len());
    assert!(columns.runs.len() == columns.firings.len());
    assert!(columns.runs.len() == columns.attempts.len());
    assert!(columns.runs.len() == columns.signals.len());
    assert!(columns.runs.len() == columns.total);
    assert!(columns.total <= MAX_BATCH_SIGNALS);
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
                 state = CASE WHEN l.state = 'queued' THEN 'dropped' ELSE l.state END,
                 finished_at = CASE WHEN l.state = 'queued' THEN clock_timestamp() ELSE s.finished_at END
             FROM locked l
             WHERE s.run_id = l.run_id AND s.execution = l.execution
               AND s.firing = l.firing AND s.attempt = l.attempt
               AND l.state <> 'done'
               AND (l.state = 'queued' OR s.signal IS DISTINCT FROM l.signal)
             RETURNING s.run_id, s.execution, s.firing, s.attempt, s.state
         ), cleared AS (
             DELETE FROM flow.timer t USING locked l
             WHERE (l.state IN ('queued', 'dropped') OR t.stall_ms IS NOT NULL)
               AND l.state <> 'done'
               AND t.run_id = l.run_id AND t.execution = l.execution
               AND t.firing = l.firing AND t.attempt = l.attempt
         )
         SELECT l.run_id, l.execution, l.firing, l.attempt,
                CASE WHEN l.state = 'queued' AND l.run_id <> ALL($6::uuid[])
                          AND NOT EXISTS (
                              SELECT 1 FROM flow.inbox m
                              WHERE m.run_id = l.run_id
                                AND m.dedupe_key = concat('step:', l.execution, ':', l.firing, ':', l.attempt)
                          )
                     THEN l.signal = 'kill' END
         FROM locked l",
    )
    .bind(&columns.runs)
    .bind(&columns.executions)
    .bind(&columns.firings)
    .bind(&columns.attempts)
    .bind(&columns.signals)
    .bind(&columns.closing)
    .fetch_all(&mut **tx)
    .await?;
    if targets.len() != columns.total {
        return Err(invalid("step signal target missing or inactive"));
    }
    Ok(targets)
}

async fn enqueue_targets(
    tx: &mut Transaction<'_, Postgres>,
    targets: Vec<(uuid::Uuid, i32, i64, i32, Option<bool>)>,
) -> Result<(), sqlx::Error> {
    assert!(targets.len() <= MAX_BATCH_SIGNALS);
    for (run, execution, firing, attempt, killed) in targets {
        assert!(execution >= 0);
        assert!(firing >= 0);
        assert!(attempt >= 0);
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

pub(super) async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    batch: &[(&Lease, &Save)],
) -> Result<(), sqlx::Error> {
    assert!(batch.len() <= super::MAX_BATCH);
    let columns = collect_columns(batch)?;
    assert!(columns.total <= MAX_BATCH_SIGNALS);
    if columns.total == 0 {
        return Ok(());
    }
    let targets = fetch_targets(tx, &columns).await?;
    assert!(targets.len() == columns.total);
    assert!(!targets.is_empty());
    enqueue_targets(tx, targets).await
}

#[cfg(test)]
mod tests {
    use super::{Lease, Save, collect_columns};

    fn lease(id: u128) -> Lease {
        Lease {
            shard: 0,
            run_id: uuid::Uuid::from_u128(id),
            execution: 0,
            next_seq: 0,
            lease_no: 1,
            owner: "signals-test".into(),
            digest: Vec::new(),
            version: 1,
        }
    }

    #[test]
    fn five_valid_saves_preserve_all_4500_signals() -> Result<(), sqlx::Error> {
        let leases: Vec<_> = (1..=5).map(lease).collect();
        let save = Save {
            signals: (0..900)
                .map(|firing| (firing, 0, "cancel".into()))
                .collect(),
            ..Save::default()
        };
        let batch: Vec<_> = leases.iter().map(|lease| (lease, &save)).collect();
        let columns = collect_columns(&batch)?;
        assert_eq!(columns.total, 4500);
        assert!(columns.closing.is_empty());
        for (index, run) in columns.runs.iter().enumerate() {
            assert_eq!(*run, leases[index / 900].run_id);
            assert_eq!(columns.executions[index], 0);
            assert_eq!(
                columns.firings[index],
                i64::try_from(index % 900).map_err(|_| super::invalid("test index overflow"))?
            );
            assert_eq!(columns.attempts[index], 0);
            assert_eq!(columns.signals[index], "cancel");
        }
        Ok(())
    }

    #[test]
    fn oversized_save_and_invalid_signal_are_errors() {
        let lease = lease(1);
        let mut save = Save {
            signals: (0..1001).map(|firing| (firing, 0, "kill".into())).collect(),
            ..Save::default()
        };
        assert!(
            matches!(collect_columns(&[(&lease, &save)]), Err(sqlx::Error::Protocol(message)) if message == "signal limit exceeded")
        );
        save.signals = vec![(0, 0, String::new())];
        assert!(
            matches!(collect_columns(&[(&lease, &save)]), Err(sqlx::Error::Protocol(message)) if message == "invalid step signal")
        );
        save.signals = vec![(0, 0, "kill".into()), (0, 0, "cancel".into())];
        assert!(
            matches!(collect_columns(&[(&lease, &save)]), Err(sqlx::Error::Protocol(message)) if message == "duplicate step signal")
        );
    }
}
