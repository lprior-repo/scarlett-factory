use sqlx::{PgPool, Postgres, Row, Transaction};

use super::{
    effect_receipt,
    inbox::enqueue_locked,
    types::{ShardLease, StepKey},
};

pub(super) async fn resolve(
    tx: &mut Transaction<'_, Postgres>,
    takeover: Option<&ShardLease>,
    limit: i64,
) -> Result<(u64, bool), sqlx::Error> {
    resolve_inner(tx, takeover, limit, None, None).await
}

const RESOLVE_SQL: &str = "WITH predecessors AS (
             SELECT s.run_id, s.execution, s.firing, s.attempt, s.claim_no, s.local_lease
             FROM flow.step s
             JOIN flow.run r USING (run_id, execution, shard)
             WHERE s.shard = $1 AND s.local_lease < $2
               AND s.state = 'running' AND r.status IN ('running','waiting-budget')
               AND NOT EXISTS (
                   SELECT 1 FROM flow.timer t
                   WHERE t.run_id = s.run_id AND t.execution = s.execution
                     AND t.firing = s.firing AND t.attempt = s.attempt
                     AND t.kind IN ('timeout','cancel_grace','stall','run_stall') AND t.due_at <= statement_timestamp()
               )
             ORDER BY s.created_at, s.run_id, s.execution, s.firing, s.attempt
             LIMIT $3 FOR UPDATE OF s
         ), expired AS (
             SELECT s.run_id, s.execution, s.firing, s.attempt, s.claim_no, s.local_lease
             FROM flow.shard h JOIN flow.step s ON s.shard = h.shard
             JOIN flow.run r ON r.run_id = s.run_id AND r.execution = s.execution
                            AND r.shard = h.shard AND r.engine_version = h.engine_version
             WHERE $1 IS NULL AND s.local_lease IS NULL
               AND s.state = 'running' AND r.status IN ('running','waiting-budget')
               AND s.claim_until <= statement_timestamp()
               AND ($4::integer IS NULL OR h.engine_version = $4)
               AND ($5::uuid IS NULL OR s.run_id = $5)
               AND NOT EXISTS (
                   SELECT 1 FROM flow.timer t
                   WHERE t.run_id = s.run_id AND t.execution = s.execution
                     AND t.firing = s.firing AND t.attempt = s.attempt
                     AND t.kind IN ('timeout','cancel_grace','stall','run_stall') AND t.due_at <= statement_timestamp()
               )
               AND (s.repeat <> 'never' OR s.signal IS NOT NULL OR NOT EXISTS (
                   SELECT 1 FROM flow.effect_receipt e
                   WHERE e.run_id = s.run_id AND e.execution = s.execution
                     AND e.firing = s.firing AND e.attempt = s.attempt AND e.claim_no = s.claim_no
                     AND e.outcome IS NULL AND e.checked_at IS NULL
               ))
             ORDER BY s.claim_until, s.created_at, s.run_id, s.execution, s.firing, s.attempt
             LIMIT $3 FOR SHARE OF h SKIP LOCKED FOR UPDATE OF s SKIP LOCKED
         ), candidates AS (
             SELECT * FROM predecessors UNION ALL SELECT * FROM expired
         ), changed AS (
             UPDATE flow.step s
             SET state = CASE WHEN s.repeat = 'never' AND s.claim_no < 5 AND EXISTS (
                                  SELECT 1 FROM public.scarlett_stage_checkpoint_intents i
                                  WHERE i.run_id=s.run_id AND i.execution=s.execution
                                    AND i.firing=s.firing AND i.attempt=s.attempt
                              ) THEN 'queued'
                              WHEN s.signal IS NOT NULL OR s.repeat = 'never' OR s.claim_no >= 5
                              THEN 'done' ELSE 'queued' END,
                 finished_at = CASE WHEN s.repeat = 'never' AND s.claim_no < 5 AND EXISTS (
                                  SELECT 1 FROM public.scarlett_stage_checkpoint_intents i
                                  WHERE i.run_id=s.run_id AND i.execution=s.execution
                                    AND i.firing=s.firing AND i.attempt=s.attempt
                              ) THEN NULL
                              WHEN s.signal IS NOT NULL OR s.repeat = 'never' OR s.claim_no >= 5
                              THEN clock_timestamp() ELSE NULL END,
                 local_lease = NULL, claimed_by = NULL, claim_until = NULL
             FROM candidates c
             WHERE s.run_id = c.run_id AND s.execution = c.execution
               AND s.firing = c.firing AND s.attempt = c.attempt
               AND s.state = 'running' AND s.claim_no = c.claim_no
               AND s.local_lease IS NOT DISTINCT FROM c.local_lease
               AND NOT EXISTS (
                   SELECT 1 FROM flow.timer t
                   WHERE t.run_id = s.run_id AND t.execution = s.execution
                     AND t.firing = s.firing AND t.attempt = s.attempt
                     AND t.kind IN ('timeout','cancel_grace','stall','run_stall') AND t.due_at <= clock_timestamp()
               )
             RETURNING s.run_id, s.execution, s.firing, s.attempt, s.state, s.signal, s.repeat, s.claim_no
         ), cleared AS (
             DELETE FROM flow.timer t USING changed c
             WHERE c.state = 'done' AND t.run_id = c.run_id AND t.execution = c.execution
               AND t.firing = c.firing AND t.attempt = c.attempt
               AND t.kind IN ('timeout','cancel_grace','stall','run_stall')
         )
         SELECT c.run_id, c.execution, c.firing, c.attempt, c.claim_no,
                CASE WHEN c.state = 'queued' THEN NULL
                     WHEN c.signal = 'cancel' THEN 'cancelled'
                     WHEN c.signal = 'kill' THEN 'killed'
                     WHEN c.repeat = 'never' THEN 'uncertain'
                     ELSE 'worker_lost' END AS failure,
                c.state = 'queued' AND EXISTS (
                    SELECT 1 FROM flow.inbox i WHERE i.run_id = c.run_id
                      AND i.dedupe_key = concat('step:', c.execution, ':', c.firing, ':', c.attempt)
                ) AS already_completed
         FROM candidates selected LEFT JOIN changed c USING (run_id, execution, firing, attempt)
         ORDER BY selected.run_id, selected.execution, selected.firing, selected.attempt";

async fn enqueue_failures(
    tx: &mut Transaction<'_, Postgres>,
    rows: &[sqlx::postgres::PgRow],
) -> Result<(u64, i64), sqlx::Error> {
    let row_count = i64::try_from(rows.len())
        .map_err(|_| sqlx::Error::Protocol("row count overflow".into()))?;
    let row_count_u64 = u64::try_from(rows.len())
        .map_err(|_| sqlx::Error::Protocol("row count overflow".into()))?;
    let mut resolved = 0;
    for row in rows {
        let Some(run_id) = row.try_get::<Option<uuid::Uuid>, _>("run_id")? else {
            continue;
        };
        resolved += 1;
        assert!(
            resolved <= row_count_u64,
            "resolved count exceeds fetched rows"
        );
        if row.try_get::<bool, _>("already_completed")? {
            return Err(sqlx::Error::Protocol("requeue inbox conflict".into()));
        }
        let Some(class) = row.try_get::<Option<&str>, _>("failure")? else {
            continue;
        };
        let execution: i32 = row.try_get("execution")?;
        let firing: i64 = row.try_get("firing")?;
        let attempt: i32 = row.try_get("attempt")?;
        let key = format!("step:{execution}:{firing}:{attempt}");
        let recorded = if class == "uncertain" {
            let step = StepKey {
                run_id,
                execution,
                firing,
                attempt,
            };
            effect_receipt::recorded(tx, step, row.try_get("claim_no")?).await?
        } else {
            None
        };
        let body = match recorded {
            Some(body) => body,
            None => format!(
                "{{\"class\":\"{class}\",\"execution\":{execution},\"firing\":{firing},\"attempt\":{attempt}}}"
            ),
        };
        if !enqueue_locked(tx, run_id, &key, &body).await? {
            return Err(sqlx::Error::Protocol("expiry inbox conflict".into()));
        }
    }
    Ok((resolved, row_count))
}

async fn resolve_inner(
    tx: &mut Transaction<'_, Postgres>,
    takeover: Option<&ShardLease>,
    limit: i64,
    version: Option<i32>,
    run: Option<uuid::Uuid>,
) -> Result<(u64, bool), sqlx::Error> {
    let rows = sqlx::query(RESOLVE_SQL)
        .bind(takeover.map(|lease| lease.shard))
        .bind(takeover.map(|lease| lease.lease_no))
        .bind(limit)
        .bind(version)
        .bind(run)
        .fetch_all(&mut **tx)
        .await?;

    let (resolved, row_count) = enqueue_failures(tx, &rows).await?;
    Ok((resolved, row_count == limit))
}

pub(crate) async fn resolve_run(
    tx: &mut Transaction<'_, Postgres>,
    run: uuid::Uuid,
    version: i32,
    limit: i64,
) -> Result<u64, sqlx::Error> {
    let (resolved, _) = resolve_inner(tx, None, limit, Some(version), Some(run)).await?;
    Ok(resolved)
}

pub async fn sweep(pool: &PgPool, limit: i64) -> Result<usize, sqlx::Error> {
    sweep_inner(pool, limit, None).await
}

pub(crate) async fn sweep_version(
    pool: &PgPool,
    limit: i64,
    version: i32,
) -> Result<usize, sqlx::Error> {
    sweep_inner(pool, limit, Some(version)).await
}

async fn sweep_inner(
    pool: &PgPool,
    limit: i64,
    version: Option<i32>,
) -> Result<usize, sqlx::Error> {
    if limit <= 0 {
        return Ok(0);
    }
    assert!(limit > 0, "sweep requires a positive batch limit");
    let limit_u64 =
        u64::try_from(limit).map_err(|_| sqlx::Error::Protocol("limit overflow".into()))?;
    let mut tx = pool.begin().await?;
    let (handled, _) = resolve_inner(&mut tx, None, limit, version, None).await?;
    assert!(
        handled <= limit_u64,
        "sweep handled more steps than requested"
    );
    tx.commit().await?;
    usize::try_from(handled).map_err(|_| sqlx::Error::Protocol("handled count overflow".into()))
}
