use sqlx::{Postgres, Row, Transaction};

use super::super::types::{Lease, Save};

fn invalid(message: &str) -> sqlx::Error {
    sqlx::Error::Protocol(message.to_owned().into())
}

pub(super) async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    batch: &[(&Lease, &Save)],
) -> Result<bool, sqlx::Error> {
    let fired_len: usize = batch.iter().map(|(_, save)| save.fired.len()).sum();
    if fired_len > 0 {
        let mut runs = Vec::with_capacity(fired_len);
        let mut executions = Vec::with_capacity(fired_len);
        let mut firings = Vec::with_capacity(fired_len);
        let mut attempts = Vec::with_capacity(fired_len);
        let mut kinds = Vec::with_capacity(fired_len);
        let mut lock_runs = Vec::new();
        let mut lock_executions = Vec::new();
        let mut lock_firings = Vec::new();
        let mut lock_attempts = Vec::new();
        for (lease, save) in batch {
            for &(firing, attempt, ref kind) in &save.fired {
                runs.push(lease.run_id);
                executions.push(lease.execution);
                firings.push(firing);
                attempts.push(attempt);
                kinds.push(kind.as_str());
                if kind == "timeout" || kind == "cancel_grace" {
                    lock_runs.push(lease.run_id);
                    lock_executions.push(lease.execution);
                    lock_firings.push(firing);
                    lock_attempts.push(attempt);
                }
            }
        }
        if !lock_runs.is_empty() {
            sqlx::query(
                "SELECT s.run_id, s.execution, s.firing, s.attempt
                 FROM flow.step s
                 JOIN unnest($1::uuid[],$2::int[],$3::bigint[],$4::int[])
                   AS e(run_id,execution,firing,attempt)
                   ON s.run_id=e.run_id AND s.execution=e.execution
                  AND s.firing=e.firing AND s.attempt=e.attempt
                 ORDER BY s.run_id, s.execution, s.firing, s.attempt
                 FOR UPDATE",
            )
            .bind(&lock_runs)
            .bind(&lock_executions)
            .bind(&lock_firings)
            .bind(&lock_attempts)
            .fetch_all(&mut **tx)
            .await?;
        }
        let row = sqlx::query(
            "WITH expected AS (
                 SELECT * FROM unnest($1::uuid[],$2::int[],$3::bigint[],$4::int[],$5::text[])
                 AS e(run_id,execution,firing,attempt,kind)
             ), deleted AS (
                 DELETE FROM flow.timer t USING expected e
                 WHERE t.run_id=e.run_id AND t.execution=e.execution
                   AND t.firing=e.firing AND t.attempt=e.attempt AND t.kind=e.kind
                   AND t.due_at <= statement_timestamp()
                 RETURNING t.run_id
             )
             SELECT (SELECT count(*) FROM expected) AS expected,
                    (SELECT count(*) FROM deleted) AS deleted",
        )
        .bind(&runs)
        .bind(&executions)
        .bind(&firings)
        .bind(&attempts)
        .bind(&kinds)
        .fetch_one(&mut **tx)
        .await?;
        if row.get::<i64, _>("expected") != row.get::<i64, _>("deleted") {
            return Ok(false);
        }
        sqlx::query(
            "DELETE FROM flow.timer t
             USING unnest($1::uuid[],$2::int[],$3::bigint[],$4::int[],$5::text[])
               AS e(run_id,execution,firing,attempt,kind)
             WHERE e.kind IN ('timeout','cancel_grace')
               AND t.run_id=e.run_id AND t.execution=e.execution
               AND t.firing=e.firing AND t.attempt=e.attempt
               AND t.kind IN ('timeout','cancel_grace') AND t.kind <> e.kind",
        )
        .bind(&runs)
        .bind(&executions)
        .bind(&firings)
        .bind(&attempts)
        .bind(&kinds)
        .execute(&mut **tx)
        .await?;

        let mut timeout_runs = Vec::new();
        let mut timeout_executions = Vec::new();
        let mut timeout_firings = Vec::new();
        let mut timeout_attempts = Vec::new();
        for (lease, save) in batch {
            for &(firing, attempt, ref kind) in &save.fired {
                if kind == "timeout" || kind == "cancel_grace" {
                    timeout_runs.push(lease.run_id);
                    timeout_executions.push(lease.execution);
                    timeout_firings.push(firing);
                    timeout_attempts.push(attempt);
                }
            }
        }
        if !timeout_runs.is_empty() {
            sqlx::query(
                "UPDATE flow.step s
                 SET state='dropped', signal='kill', claimed_by=NULL, claim_until=NULL, local_lease=NULL
                 FROM unnest($1::uuid[],$2::int[],$3::bigint[],$4::int[])
                    AS e(run_id,execution,firing,attempt)
                 WHERE s.run_id=e.run_id AND s.execution=e.execution
                   AND s.firing=e.firing AND s.attempt=e.attempt
                   AND s.state IN ('queued','running')",
            )
            .bind(&timeout_runs)
            .bind(&timeout_executions)
            .bind(&timeout_firings)
            .bind(&timeout_attempts)
            .execute(&mut **tx)
            .await?;
        }
    }

    let timer_len: usize = batch.iter().map(|(_, save)| save.timers.len()).sum();
    if timer_len == 0 {
        return Ok(true);
    }
    let mut runs = Vec::with_capacity(timer_len);
    let mut executions = Vec::with_capacity(timer_len);
    let mut firings = Vec::with_capacity(timer_len);
    let mut attempts = Vec::with_capacity(timer_len);
    let mut kinds = Vec::with_capacity(timer_len);
    let mut delays = Vec::with_capacity(timer_len);
    for (lease, save) in batch {
        for timer in &save.timers {
            runs.push(lease.run_id);
            executions.push(lease.execution);
            firings.push(timer.firing);
            attempts.push(timer.attempt);
            kinds.push(timer.kind.as_str());
            delays.push(timer.delay_ms);
        }
    }
    let mut new_runs = Vec::new();
    let mut new_executions = Vec::new();
    let mut new_firings = Vec::new();
    let mut new_attempts = Vec::new();
    for (lease, save) in batch {
        for step in &save.steps {
            new_runs.push(lease.run_id);
            new_executions.push(lease.execution);
            new_firings.push(step.firing);
            new_attempts.push(step.attempt);
        }
    }
    let mut control_runs = Vec::new();
    let mut control_executions = Vec::new();
    let mut control_firings = Vec::new();
    let mut control_attempts = Vec::new();
    for (lease, save) in batch {
        for timer in &save.timers {
            if timer.kind == "timeout" || timer.kind == "cancel_grace" {
                control_runs.push(lease.run_id);
                control_executions.push(lease.execution);
                control_firings.push(timer.firing);
                control_attempts.push(timer.attempt);
            }
        }
    }
    if !control_runs.is_empty() {
        let rows = sqlx::query(
            "SELECT s.state
             FROM flow.step s
             JOIN unnest($1::uuid[],$2::int[],$3::bigint[],$4::int[])
               AS e(run_id,execution,firing,attempt)
               ON s.run_id=e.run_id AND s.execution=e.execution
              AND s.firing=e.firing AND s.attempt=e.attempt
             ORDER BY s.run_id, s.execution, s.firing, s.attempt
             FOR UPDATE",
        )
        .bind(&control_runs)
        .bind(&control_executions)
        .bind(&control_firings)
        .bind(&control_attempts)
        .fetch_all(&mut **tx)
        .await?;
        if rows.iter().any(|row| {
            let state: &str = row.get("state");
            state != "queued" && state != "running"
        }) {
            return Ok(false);
        }
        let matched = sqlx::query(
            "SELECT count(*) AS matched
             FROM unnest($1::uuid[],$2::int[],$3::bigint[],$4::int[])
               AS e(run_id,execution,firing,attempt)
             WHERE EXISTS (
                 SELECT 1 FROM flow.step s
                 WHERE s.run_id=e.run_id AND s.execution=e.execution
                   AND s.firing=e.firing AND s.attempt=e.attempt
                   AND s.state IN ('queued','running')
             ) OR EXISTS (
                 SELECT 1 FROM unnest($5::uuid[],$6::int[],$7::bigint[],$8::int[])
                   AS n(run_id,execution,firing,attempt)
                 WHERE n.run_id=e.run_id AND n.execution=e.execution
                   AND n.firing=e.firing AND n.attempt=e.attempt
             )",
        )
        .bind(&control_runs)
        .bind(&control_executions)
        .bind(&control_firings)
        .bind(&control_attempts)
        .bind(&new_runs)
        .bind(&new_executions)
        .bind(&new_firings)
        .bind(&new_attempts)
        .fetch_one(&mut **tx)
        .await?;
        if matched.get::<i64, _>("matched") != control_runs.len() as i64 {
            return Ok(false);
        }
    }
    sqlx::query(
        "INSERT INTO flow.timer (run_id,execution,firing,attempt,kind,shard,due_at)\
         SELECT e.run_id,e.execution,e.firing,e.attempt,e.kind,r.shard,\
                statement_timestamp() + (e.delay_ms::double precision * interval '1 millisecond')\
         FROM unnest($1::uuid[],$2::int[],$3::bigint[],$4::int[],$5::text[],$6::bigint[])
            AS e(run_id,execution,firing,attempt,kind,delay_ms)
         JOIN flow.run r ON r.run_id=e.run_id
         LEFT JOIN flow.step s ON s.run_id=e.run_id AND s.execution=e.execution
           AND s.firing=e.firing AND s.attempt=e.attempt
         WHERE e.kind='retry' OR s.state IN ('queued','running')
            OR (s.run_id IS NULL AND EXISTS (
                SELECT 1 FROM unnest($7::uuid[],$8::int[],$9::bigint[],$10::int[])
                  AS n(run_id,execution,firing,attempt)
                WHERE n.run_id=e.run_id AND n.execution=e.execution
                  AND n.firing=e.firing AND n.attempt=e.attempt
            ))",
    )
    .bind(&runs)
    .bind(&executions)
    .bind(&firings)
    .bind(&attempts)
    .bind(&kinds)
    .bind(&delays)
    .bind(&new_runs)
    .bind(&new_executions)
    .bind(&new_firings)
    .bind(&new_attempts)
    .execute(&mut **tx)
    .await?;
    Ok(true)
}
