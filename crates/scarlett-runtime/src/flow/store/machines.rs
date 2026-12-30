use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use super::inbox::enqueue_locked;

pub async fn heartbeat(pool: &PgPool, machine: &str) -> Result<bool, sqlx::Error> {
    if machine.is_empty() {
        return Ok(false);
    }
    sqlx::query_scalar(
        "INSERT INTO flow.machine (machine, seen_at) VALUES ($1, clock_timestamp())
         ON CONFLICT (machine) DO UPDATE SET seen_at = clock_timestamp(), lost_at = NULL
         RETURNING old.lost_at IS NOT NULL",
    )
    .bind(machine)
    .fetch_one(pool)
    .await
}

pub async fn sweep(pool: &PgPool, limit: i64) -> Result<u64, sqlx::Error> {
    sweep_inner(pool, limit, None).await
}

pub(crate) async fn sweep_version(
    pool: &PgPool,
    limit: i64,
    version: i32,
) -> Result<u64, sqlx::Error> {
    sweep_inner(pool, limit, Some(version)).await
}

async fn sweep_inner(pool: &PgPool, limit: i64, version: Option<i32>) -> Result<u64, sqlx::Error> {
    if limit <= 0 {
        return Ok(0);
    }
    let mut tx = pool.begin().await?;
    let rows = sqlx::query(
        "WITH stale AS (
             SELECT machine FROM flow.machine m
             WHERE machine <> '' AND (lost_at IS NULL OR $2::integer IS NOT NULL)
               AND seen_at <= statement_timestamp() - interval '10 minutes'
               AND ($2::integer IS NULL OR EXISTS (
                   SELECT 1 FROM flow.shard h WHERE h.engine_version=$2 AND (
                       EXISTS (SELECT 1 FROM flow.step s WHERE s.shard=h.shard AND s.machine=m.machine
                               AND s.state IN ('queued','running') AND s.queue <> 'wait')
                       OR EXISTS (SELECT 1 FROM flow.scope c WHERE c.shard=h.shard AND c.machine=m.machine
                                  AND c.state IN ('acquiring','held','releasing'))
                   )
               ))
             ORDER BY seen_at, machine
             LIMIT $1 FOR UPDATE SKIP LOCKED
         )
         UPDATE flow.machine m SET lost_at = coalesce(m.lost_at, clock_timestamp())
         FROM stale WHERE m.machine = stale.machine AND (m.lost_at IS NULL OR $2::integer IS NOT NULL)
           AND m.seen_at <= clock_timestamp() - interval '10 minutes'
         RETURNING m.machine",
    )
    .bind(limit)
    .bind(version)
    .fetch_all(&mut *tx)
    .await?;
    if !rows.is_empty() {
        let machines = rows
            .iter()
            .map(|row| row.try_get::<&str, _>("machine"))
            .collect::<Result<Vec<_>, _>>()?;
        recover(&mut tx, &machines, None, version).await?;
    }
    tx.commit().await?;
    Ok(rows.len() as u64)
}

pub async fn lost(pool: &PgPool, machine: &str, limit: i64) -> Result<usize, sqlx::Error> {
    if machine.is_empty() || limit <= 0 {
        return Ok(0);
    }
    let mut tx = pool.begin().await?;
    let active: Option<bool> = sqlx::query_scalar(
        "SELECT lost_at IS NULL FROM flow.machine WHERE machine = $1 FOR UPDATE",
    )
    .bind(machine)
    .fetch_optional(&mut *tx)
    .await?;
    let settled = if active == Some(true) {
        0
    } else {
        recover(&mut tx, &[machine], Some(limit), None).await?
    };
    tx.commit().await?;
    Ok(settled)
}

async fn recover(
    tx: &mut Transaction<'_, Postgres>,
    machines: &[&str],
    limit: Option<i64>,
    version: Option<i32>,
) -> Result<usize, sqlx::Error> {
    let shards: Vec<i16> = sqlx::query_scalar(
        "SELECT shard FROM flow.shard
         WHERE shard IN (
             SELECT shard FROM flow.step
             WHERE machine = ANY($1) AND queue <> 'wait' AND state IN ('queued', 'running')
             UNION ALL
             SELECT shard FROM flow.scope
             WHERE machine = ANY($1) AND state IN ('acquiring', 'held', 'releasing')
         )
         AND engine_version > 0 AND ($2::integer IS NULL OR engine_version = $2)
         ORDER BY shard FOR NO KEY UPDATE",
    )
    .bind(machines)
    .bind(version)
    .fetch_all(&mut **tx)
    .await?;
    if shards.is_empty() {
        return Ok(0);
    }

    let steps = sqlx::query_as::<_, (Uuid, i32, i64, i32, String)>(
        "WITH targets AS MATERIALIZED (
             SELECT s.run_id, s.execution, s.firing, s.attempt, s.signal
             FROM flow.step s JOIN flow.run r USING (run_id, execution, shard)
             WHERE s.shard = ANY($1) AND s.machine = ANY($2)
               AND r.status = 'running' AND s.queue <> 'wait' AND s.state IN ('queued', 'running')
               AND NOT EXISTS (
                   SELECT 1 FROM flow.timer t
                   WHERE (t.run_id, t.execution, t.firing, t.attempt) =
                         (s.run_id, s.execution, s.firing, s.attempt)
                     AND t.kind IN ('timeout', 'cancel_grace') AND t.due_at <= statement_timestamp()
               )
             ORDER BY s.run_id, s.execution, s.firing, s.attempt
             LIMIT $3 FOR UPDATE OF s
         ), settled AS (
             UPDATE flow.step s
             SET state = 'done', claim_no = s.claim_no + 1, signal = NULL,
                 local_lease = NULL, claimed_by = NULL, claim_until = NULL
             FROM targets t
             WHERE (s.run_id, s.execution, s.firing, s.attempt) =
                   (t.run_id, t.execution, t.firing, t.attempt)
               AND NOT EXISTS (
                   SELECT 1 FROM flow.timer due
                   WHERE (due.run_id, due.execution, due.firing, due.attempt) =
                         (t.run_id, t.execution, t.firing, t.attempt)
                     AND due.kind IN ('timeout', 'cancel_grace') AND due.due_at <= clock_timestamp()
               )
             RETURNING s.run_id, s.execution, s.firing, s.attempt,
                CASE t.signal WHEN 'cancel' THEN 'cancelled' WHEN 'kill' THEN 'killed'
                     ELSE 'workspace_lost' END AS class
         ), cleared AS (
             DELETE FROM flow.timer t USING settled s
             WHERE (t.run_id, t.execution, t.firing, t.attempt) =
                   (s.run_id, s.execution, s.firing, s.attempt)
               AND t.kind IN ('timeout', 'cancel_grace')
         )
         SELECT * FROM settled ORDER BY run_id, execution, firing, attempt",
    )
    .bind(&shards)
    .bind(machines)
    .bind(limit)
    .fetch_all(&mut **tx)
    .await?;
    let count = steps.len();
    for (run_id, execution, firing, attempt, class) in steps {
        let key = format!("step:{execution}:{firing}:{attempt}");
        let body = format!(
            "{{\"class\":\"{class}\",\"execution\":{execution},\"firing\":{firing},\"attempt\":{attempt}}}"
        );
        if !enqueue_locked(tx, run_id, &key, &body).await? {
            return Err(sqlx::Error::Protocol(
                "workspace_lost step inbox conflict".into(),
            ));
        }
    }

    let remaining = limit.map(|limit| limit - count as i64);
    if remaining == Some(0) {
        return Ok(count);
    }
    let scopes = sqlx::query(
        "WITH targets AS (
             SELECT s.run_id, s.execution, s.scope, s.instance, s.machine, s.sandbox_ref,
                    s.state, r.status = 'running' AND r.execution = s.execution AS current_run
             FROM flow.scope s JOIN flow.run r USING (run_id, shard)
             WHERE s.shard = ANY($1) AND s.machine = ANY($2)
               AND s.state IN ('acquiring', 'held', 'releasing')
             ORDER BY s.run_id, s.execution, s.scope, s.instance
             LIMIT $3 FOR NO KEY UPDATE OF s
         ), settled AS (
             UPDATE flow.scope s
             SET state = CASE WHEN t.state = 'releasing' THEN 'released' ELSE 'failed' END,
                 machine = NULL, sandbox_ref = NULL, claim_no = s.claim_no + 1,
                 claimed_by = NULL, claim_until = NULL
             FROM targets t
             WHERE (s.run_id, s.execution, s.scope, s.instance) =
                   (t.run_id, t.execution, t.scope, t.instance)
             RETURNING t.*
         )
         SELECT * FROM settled ORDER BY run_id, execution, scope, instance",
    )
    .bind(&shards)
    .bind(machines)
    .bind(remaining)
    .fetch_all(&mut **tx)
    .await?;
    let total = count + scopes.len();
    for row in scopes {
        if row.try_get::<&str, _>("state")? == "releasing"
            || !row.try_get::<bool, _>("current_run")?
        {
            continue;
        }
        let run_id: Uuid = row.try_get("run_id")?;
        let execution: i32 = row.try_get("execution")?;
        let scope: i32 = row.try_get("scope")?;
        let instance: i32 = row.try_get("instance")?;
        let machine: &str = row.try_get("machine")?;
        let sandbox_ref: Option<&str> = row.try_get("sandbox_ref")?;
        let key = format!("scope:{execution}:{scope}:{instance}:lost");
        let body = serde_json::json!({
            "state": "failed",
            "scope": scope,
            "execution": execution,
            "instance": instance,
            "machine": machine,
            "sandbox_ref": sandbox_ref,
            "class": "workspace_lost",
        })
        .to_string();
        if !enqueue_locked(tx, run_id, &key, &body).await? {
            return Err(sqlx::Error::Protocol(
                "workspace_lost scope inbox conflict".into(),
            ));
        }
    }
    Ok(total)
}
