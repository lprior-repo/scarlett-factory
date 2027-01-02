use sqlx::{Postgres, Row, Transaction};
use uuid::Uuid;

use super::super::types::{Lease, Save};
use super::{MAX_ACTIVE, MAX_BATCH};

struct Fired<'a> {
    runs: Vec<Uuid>,
    executions: Vec<i32>,
    firings: Vec<i64>,
    attempts: Vec<i32>,
    kinds: Vec<&'a str>,
    control_runs: Vec<Uuid>,
    control_executions: Vec<i32>,
    control_firings: Vec<i64>,
    control_attempts: Vec<i32>,
}

struct Timers<'a> {
    runs: Vec<Uuid>,
    executions: Vec<i32>,
    firings: Vec<i64>,
    attempts: Vec<i32>,
    kinds: Vec<&'a str>,
    delays: Vec<i64>,
    control_runs: Vec<Uuid>,
    control_executions: Vec<i32>,
    control_firings: Vec<i64>,
    control_attempts: Vec<i32>,
}

struct NewSteps {
    runs: Vec<Uuid>,
    executions: Vec<i32>,
    firings: Vec<i64>,
    attempts: Vec<i32>,
}

fn is_control(kind: &str) -> bool {
    matches!(kind, "timeout" | "cancel_grace" | "stall" | "run_stall")
}

fn fired_total(batch: &[(&Lease, &Save)]) -> usize {
    batch.iter().map(|(_, save)| save.fired.len()).sum()
}

fn timer_total(batch: &[(&Lease, &Save)]) -> usize {
    batch.iter().map(|(_, save)| save.timers.len()).sum()
}

fn collect_fired<'a>(batch: &[(&Lease, &'a Save)]) -> Fired<'a> {
    assert!(batch.len() <= MAX_BATCH);
    let mut fired = Fired {
        runs: Vec::with_capacity(fired_total(batch)),
        executions: Vec::with_capacity(fired_total(batch)),
        firings: Vec::with_capacity(fired_total(batch)),
        attempts: Vec::with_capacity(fired_total(batch)),
        kinds: Vec::with_capacity(fired_total(batch)),
        control_runs: Vec::new(),
        control_executions: Vec::new(),
        control_firings: Vec::new(),
        control_attempts: Vec::new(),
    };
    for (lease, save) in batch {
        for &(firing, attempt, ref kind) in &save.fired {
            fired.runs.push(lease.run_id);
            fired.executions.push(lease.execution);
            fired.firings.push(firing);
            fired.attempts.push(attempt);
            fired.kinds.push(kind.as_str());
            if is_control(kind) {
                fired.control_runs.push(lease.run_id);
                fired.control_executions.push(lease.execution);
                fired.control_firings.push(firing);
                fired.control_attempts.push(attempt);
            }
        }
    }
    assert!(
        fired.runs.len() == fired.executions.len()
            && fired.runs.len() == fired.firings.len()
            && fired.runs.len() == fired.attempts.len()
            && fired.runs.len() == fired.kinds.len()
    );
    assert!(fired.control_runs.len() <= fired.runs.len());
    assert!(fired.control_runs.len() == fired.control_executions.len());
    fired
}

fn collect_timers<'a>(batch: &[(&Lease, &'a Save)]) -> Timers<'a> {
    assert!(batch.len() <= MAX_BATCH);
    let mut timers = Timers {
        runs: Vec::with_capacity(timer_total(batch)),
        executions: Vec::with_capacity(timer_total(batch)),
        firings: Vec::with_capacity(timer_total(batch)),
        attempts: Vec::with_capacity(timer_total(batch)),
        kinds: Vec::with_capacity(timer_total(batch)),
        delays: Vec::with_capacity(timer_total(batch)),
        control_runs: Vec::new(),
        control_executions: Vec::new(),
        control_firings: Vec::new(),
        control_attempts: Vec::new(),
    };
    for (lease, save) in batch {
        for timer in &save.timers {
            timers.runs.push(lease.run_id);
            timers.executions.push(lease.execution);
            timers.firings.push(timer.firing);
            timers.attempts.push(timer.attempt);
            timers.kinds.push(timer.kind.as_str());
            timers.delays.push(timer.delay_ms);
            if is_control(timer.kind.as_str()) {
                timers.control_runs.push(lease.run_id);
                timers.control_executions.push(lease.execution);
                timers.control_firings.push(timer.firing);
                timers.control_attempts.push(timer.attempt);
            }
        }
    }
    assert!(
        timers.runs.len() == timers.executions.len()
            && timers.runs.len() == timers.firings.len()
            && timers.runs.len() == timers.attempts.len()
            && timers.runs.len() == timers.kinds.len()
            && timers.runs.len() == timers.delays.len()
    );
    assert!(timers.control_runs.len() <= timers.runs.len());
    assert!(timers.control_runs.len() == timers.control_executions.len());
    timers
}

fn collect_steps(batch: &[(&Lease, &Save)]) -> NewSteps {
    assert!(batch.len() <= MAX_BATCH);
    let mut steps = NewSteps {
        runs: Vec::new(),
        executions: Vec::new(),
        firings: Vec::new(),
        attempts: Vec::new(),
    };
    for (lease, save) in batch {
        for step in &save.steps {
            steps.runs.push(lease.run_id);
            steps.executions.push(lease.execution);
            steps.firings.push(step.firing);
            steps.attempts.push(step.attempt);
        }
    }
    assert!(steps.runs.len() == steps.executions.len());
    assert!(steps.runs.len() == steps.firings.len() && steps.runs.len() == steps.attempts.len());
    steps
}

async fn lock_control_steps(
    tx: &mut Transaction<'_, Postgres>,
    fired: &Fired<'_>,
) -> Result<(), sqlx::Error> {
    assert!(!fired.control_runs.is_empty());
    assert!(
        fired.control_runs.len() == fired.control_executions.len()
            && fired.control_runs.len() == fired.control_firings.len()
            && fired.control_runs.len() == fired.control_attempts.len()
    );
    let control_len = fired.control_runs.len();
    let rows = sqlx::query(
        "SELECT s.run_id, s.execution, s.firing, s.attempt
         FROM flow.step s
         JOIN unnest($1::uuid[],$2::int[],$3::bigint[],$4::int[])
           AS e(run_id,execution,firing,attempt)
           ON s.run_id=e.run_id AND s.execution=e.execution
          AND s.firing=e.firing AND s.attempt=e.attempt
         ORDER BY s.run_id, s.execution, s.firing, s.attempt
         FOR UPDATE",
    )
    .bind(&fired.control_runs)
    .bind(&fired.control_executions)
    .bind(&fired.control_firings)
    .bind(&fired.control_attempts)
    .fetch_all(&mut **tx)
    .await?;
    assert!(rows.len() <= control_len);
    Ok(())
}

async fn delete_due(
    tx: &mut Transaction<'_, Postgres>,
    fired: &Fired<'_>,
) -> Result<bool, sqlx::Error> {
    assert!(!fired.runs.is_empty());
    assert!(
        fired.runs.len() == fired.executions.len()
            && fired.runs.len() == fired.firings.len()
            && fired.runs.len() == fired.attempts.len()
            && fired.runs.len() == fired.kinds.len()
    );
    let bound = match i64::try_from(fired.runs.len()) {
        Ok(bound) => bound,
        Err(_) => i64::MAX,
    };
    let row = sqlx::query(
        "WITH expected AS (
             SELECT * FROM unnest($1::uuid[],$2::int[],$3::bigint[],$4::int[],$5::text[])
             AS e(run_id,execution,firing,attempt,kind)
         ), deleted AS (
             DELETE FROM flow.timer t USING expected e
             WHERE t.run_id=e.run_id AND t.execution=e.execution
               AND t.firing=e.firing AND t.attempt=e.attempt AND t.kind=e.kind
               AND t.due_at <= statement_timestamp()
               AND (t.stall_ms IS NULL OR NOT EXISTS (SELECT 1 FROM flow.hold h WHERE h.run_id=t.run_id))
             RETURNING t.run_id
         )
         SELECT (SELECT count(*) FROM expected) AS expected,
                (SELECT count(*) FROM deleted) AS deleted",
    )
    .bind(&fired.runs)
    .bind(&fired.executions)
    .bind(&fired.firings)
    .bind(&fired.attempts)
    .bind(&fired.kinds)
    .fetch_one(&mut **tx)
    .await?;
    let expected = row.get::<i64, _>("expected");
    let deleted = row.get::<i64, _>("deleted");
    assert_eq!(expected, bound);
    assert!(deleted <= expected);
    Ok(expected == deleted)
}

async fn delete_opposite(
    tx: &mut Transaction<'_, Postgres>,
    fired: &Fired<'_>,
) -> Result<(), sqlx::Error> {
    assert!(!fired.runs.is_empty());
    assert!(
        fired.runs.len() == fired.executions.len()
            && fired.runs.len() == fired.firings.len()
            && fired.runs.len() == fired.attempts.len()
            && fired.runs.len() == fired.kinds.len()
    );
    let control_len = fired.control_runs.len();
    let outcome = sqlx::query(
        "DELETE FROM flow.timer t
         USING unnest($1::uuid[],$2::int[],$3::bigint[],$4::int[],$5::text[])
           AS e(run_id,execution,firing,attempt,kind)
         WHERE e.kind <> 'retry'
           AND t.run_id=e.run_id AND t.execution=e.execution
           AND t.firing=e.firing AND t.attempt=e.attempt
           AND t.kind <> 'retry' AND t.kind <> e.kind",
    )
    .bind(&fired.runs)
    .bind(&fired.executions)
    .bind(&fired.firings)
    .bind(&fired.attempts)
    .bind(&fired.kinds)
    .execute(&mut **tx)
    .await?;
    let affected = match i64::try_from(outcome.rows_affected()) {
        Ok(affected) => affected,
        Err(_) => i64::MAX,
    };
    let limit = match i64::try_from(control_len) {
        Ok(limit) => limit,
        Err(_) => i64::MAX,
    };
    assert!(affected <= limit * 3);
    Ok(())
}

async fn drop_controlled(
    tx: &mut Transaction<'_, Postgres>,
    fired: &Fired<'_>,
) -> Result<(), sqlx::Error> {
    assert!(!fired.control_runs.is_empty());
    assert!(
        fired.control_runs.len() == fired.control_executions.len()
            && fired.control_runs.len() == fired.control_firings.len()
            && fired.control_runs.len() == fired.control_attempts.len()
    );
    let control_len = fired.control_runs.len();
    let outcome = sqlx::query(
        "UPDATE flow.step s
         SET state='dropped', signal='kill', claimed_by=NULL, claim_until=NULL, local_lease=NULL,
             finished_at=clock_timestamp()
         FROM unnest($1::uuid[],$2::int[],$3::bigint[],$4::int[])
            AS e(run_id,execution,firing,attempt)
         WHERE s.run_id=e.run_id AND s.execution=e.execution
           AND s.firing=e.firing AND s.attempt=e.attempt
           AND s.state IN ('queued','running')",
    )
    .bind(&fired.control_runs)
    .bind(&fired.control_executions)
    .bind(&fired.control_firings)
    .bind(&fired.control_attempts)
    .execute(&mut **tx)
    .await?;
    let affected = match i64::try_from(outcome.rows_affected()) {
        Ok(affected) => affected,
        Err(_) => i64::MAX,
    };
    let limit = match i64::try_from(control_len) {
        Ok(limit) => limit,
        Err(_) => i64::MAX,
    };
    assert!(affected <= limit);
    Ok(())
}

async fn check_control(
    tx: &mut Transaction<'_, Postgres>,
    timers: &Timers<'_>,
    steps: &NewSteps,
) -> Result<bool, sqlx::Error> {
    assert!(!timers.control_runs.is_empty());
    assert!(
        timers.control_runs.len() == timers.control_executions.len()
            && timers.control_runs.len() == timers.control_firings.len()
            && timers.control_runs.len() == timers.control_attempts.len()
    );
    assert!(steps.runs.len() == steps.executions.len());
    let control_len = timers.control_runs.len();
    let bound = match i64::try_from(control_len) {
        Ok(bound) => bound,
        Err(_) => i64::MAX,
    };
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
    .bind(&timers.control_runs)
    .bind(&timers.control_executions)
    .bind(&timers.control_firings)
    .bind(&timers.control_attempts)
    .fetch_all(&mut **tx)
    .await?;
    assert!(rows.len() <= control_len);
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
    .bind(&timers.control_runs)
    .bind(&timers.control_executions)
    .bind(&timers.control_firings)
    .bind(&timers.control_attempts)
    .bind(&steps.runs)
    .bind(&steps.executions)
    .bind(&steps.firings)
    .bind(&steps.attempts)
    .fetch_one(&mut **tx)
    .await?;
    Ok(matched.get::<i64, _>("matched") == bound)
}

async fn insert_timers(
    tx: &mut Transaction<'_, Postgres>,
    timers: &Timers<'_>,
    steps: &NewSteps,
) -> Result<(), sqlx::Error> {
    assert!(!timers.runs.is_empty());
    assert!(
        timers.runs.len() == timers.executions.len()
            && timers.runs.len() == timers.firings.len()
            && timers.runs.len() == timers.attempts.len()
            && timers.runs.len() == timers.kinds.len()
            && timers.runs.len() == timers.delays.len()
    );
    assert!(steps.runs.len() == steps.executions.len());
    assert!(steps.runs.len() == steps.firings.len() && steps.runs.len() == steps.attempts.len());
    sqlx::query(
        "INSERT INTO flow.timer (run_id,execution,firing,attempt,kind,shard,stall_ms,due_at)\
         SELECT e.run_id,e.execution,e.firing,e.attempt,e.kind,r.shard,\
                CASE WHEN e.kind IN ('stall','run_stall') THEN e.delay_ms END,\
                CASE WHEN e.kind IN ('stall','run_stall') AND flow.activity_waiting(e.run_id,e.execution,e.firing,e.attempt,e.kind)
                     THEN 'infinity'::timestamptz
                     ELSE statement_timestamp() + (e.delay_ms::double precision * interval '1 millisecond') END \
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
    .bind(&timers.runs)
    .bind(&timers.executions)
    .bind(&timers.firings)
    .bind(&timers.attempts)
    .bind(&timers.kinds)
    .bind(&timers.delays)
    .bind(&steps.runs)
    .bind(&steps.executions)
    .bind(&steps.firings)
    .bind(&steps.attempts)
    .execute(&mut **tx)
    .await?;
    assert!(timers.runs.len() <= 3 * MAX_BATCH * MAX_ACTIVE);
    Ok(())
}

pub(super) async fn apply(
    tx: &mut Transaction<'_, Postgres>,
    batch: &[(&Lease, &Save)],
) -> Result<bool, sqlx::Error> {
    assert!(batch.len() <= MAX_BATCH);
    let fired = collect_fired(batch);
    assert!(fired.kinds.len() == fired.runs.len());
    if !fired.runs.is_empty() {
        if !fired.control_runs.is_empty() {
            lock_control_steps(tx, &fired).await?;
        }
        if !delete_due(tx, &fired).await? {
            return Ok(false);
        }
        delete_opposite(tx, &fired).await?;
        if !fired.control_runs.is_empty() {
            drop_controlled(tx, &fired).await?;
        }
    }
    let timers = collect_timers(batch);
    assert!(timers.delays.len() == timers.runs.len());
    if timers.runs.is_empty() {
        return Ok(true);
    }
    let steps = collect_steps(batch);
    if !timers.control_runs.is_empty() && !check_control(tx, &timers, &steps).await? {
        return Ok(false);
    }
    insert_timers(tx, &timers, &steps).await?;
    Ok(true)
}
