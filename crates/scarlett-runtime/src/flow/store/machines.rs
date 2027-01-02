use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use super::{effect_receipt, inbox::enqueue_locked, types::StepKey};

pub async fn heartbeat(pool: &PgPool, machine: &str) -> Result<bool, sqlx::Error> {
    if machine.is_empty() {
        return Ok(false);
    }
    assert!(
        !machine.is_empty(),
        "non-empty machine id reached the query"
    );
    let was_lost: bool = sqlx::query_scalar(
        "INSERT INTO flow.machine (machine, seen_at) VALUES ($1, clock_timestamp())
         ON CONFLICT (machine) DO UPDATE SET seen_at = clock_timestamp(), lost_at = NULL
         RETURNING old.lost_at IS NOT NULL",
    )
    .bind(machine)
    .fetch_one(pool)
    .await?;
    Ok(was_lost)
}

pub async fn sweep(pool: &PgPool, limit: i64) -> Result<u64, sqlx::Error> {
    sweep_inner(pool, limit, None).await
}

pub(crate) async fn sweep_version(
    pool: &PgPool,
    limit: i64,
    version: i32,
) -> Result<u64, sqlx::Error> {
    assert!(version > 0, "engine version is positive");
    sweep_inner(pool, limit, Some(version)).await
}

async fn sweep_inner(pool: &PgPool, limit: i64, version: Option<i32>) -> Result<u64, sqlx::Error> {
    if limit <= 0 {
        return Ok(0);
    }
    assert!(limit > 0, "sweep limit must be positive after the guard");
    let mut tx = pool.begin().await?;
    let rows = sqlx::query(
        "WITH stale AS (
             SELECT machine FROM flow.machine m
             WHERE machine <> '' AND (lost_at IS NULL OR $2::integer IS NOT NULL)
               AND seen_at <= statement_timestamp() - interval '10 minutes'
               AND NOT EXISTS (
                   SELECT 1 FROM flow.step s
                   JOIN flow.run r USING (run_id, execution, shard)
                   JOIN flow.effect_receipt e USING (run_id, execution, firing, attempt, claim_no)
                   WHERE s.machine = m.machine AND s.state = 'running' AND s.repeat = 'never'
                     AND s.signal IS NULL AND r.status IN ('running','waiting-budget')
                     AND e.outcome IS NULL AND e.checked_at IS NULL
               )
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
    let swept = rows.len();
    let limit = usize::try_from(limit)
        .map_err(|_| sqlx::Error::Protocol("sweep limit exceeds usize range".into()))?;
    assert!(swept <= limit, "swept machines must not exceed the limit");
    if !rows.is_empty() {
        let machines = rows
            .iter()
            .map(|row| row.try_get::<&str, _>("machine"))
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(machines.len(), swept, "every swept row yields a machine id");
        recover(&mut tx, &machines, None, version).await?;
    }
    tx.commit().await?;
    u64::try_from(swept)
        .map_err(|_| sqlx::Error::Protocol("swept machine count exceeds u64 range".into()))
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
    let limit = usize::try_from(limit)
        .map_err(|_| sqlx::Error::Protocol("recovery limit exceeds usize range".into()))?;
    assert!(settled <= limit, "settled count exceeds the limit");
    tx.commit().await?;
    Ok(settled)
}

async fn recover(
    tx: &mut Transaction<'_, Postgres>,
    machines: &[&str],
    limit: Option<i64>,
    version: Option<i32>,
) -> Result<usize, sqlx::Error> {
    assert!(
        !machines.is_empty(),
        "recovery requires at least one machine"
    );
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
    assert!(!shards.is_empty(), "loaded shards before settling work");
    let count = settle_steps(tx, &shards, machines, limit).await?;
    let cap =
        i64::try_from(count).map_err(|_| sqlx::Error::Protocol("step count overflow".into()))?;
    assert!(cap >= 0, "settled step count is non-negative");
    let remaining = limit.map(|bound| bound - cap);
    if remaining == Some(0) {
        return Ok(count);
    }
    let scope_count = settle_scopes(tx, &shards, machines, remaining).await?;
    let total = count + scope_count;
    assert!(total >= count, "scope settlement only adds to the total");
    Ok(total)
}

async fn settle_steps(
    tx: &mut Transaction<'_, Postgres>,
    shards: &[i16],
    machines: &[&str],
    limit: Option<i64>,
) -> Result<usize, sqlx::Error> {
    let steps = sqlx::query_as::<_, (Uuid, i32, i64, i32, String, Option<i64>)>(
        "WITH targets AS MATERIALIZED (
             SELECT s.run_id, s.execution, s.firing, s.attempt, s.signal
             FROM flow.step s JOIN flow.run r USING (run_id, execution, shard)
             WHERE s.shard = ANY($1) AND s.machine = ANY($2)
               AND r.status IN ('running','waiting-budget') AND s.queue <> 'wait' AND s.state IN ('queued', 'running')
               AND NOT EXISTS (
                   SELECT 1 FROM flow.timer t
                   WHERE (t.run_id, t.execution, t.firing, t.attempt) =
                         (s.run_id, s.execution, s.firing, s.attempt)
                     AND t.kind IN ('timeout','cancel_grace','stall','run_stall') AND t.due_at <= statement_timestamp()
               )
             ORDER BY s.run_id, s.execution, s.firing, s.attempt
             LIMIT $3 FOR UPDATE OF s
         ), settled AS (
             UPDATE flow.step s
             SET state = 'done', claim_no = s.claim_no + 1, signal = NULL,
                 finished_at = clock_timestamp(),
                 local_lease = NULL, claimed_by = NULL, claim_until = NULL
             FROM targets t
             WHERE (s.run_id, s.execution, s.firing, s.attempt) =
                   (t.run_id, t.execution, t.firing, t.attempt)
               AND NOT EXISTS (
                   SELECT 1 FROM flow.timer due
                   WHERE (due.run_id, due.execution, due.firing, due.attempt) =
                         (t.run_id, t.execution, t.firing, t.attempt)
                     AND due.kind IN ('timeout','cancel_grace','stall','run_stall') AND due.due_at <= clock_timestamp()
               )
             RETURNING s.run_id, s.execution, s.firing, s.attempt,
                CASE t.signal WHEN 'cancel' THEN 'cancelled' WHEN 'kill' THEN 'killed'
                     ELSE 'workspace_lost' END AS class,
                CASE WHEN s.repeat = 'never' AND t.signal IS NULL THEN s.claim_no - 1 END AS once
         ), cleared AS (
             DELETE FROM flow.timer t USING settled s
             WHERE (t.run_id, t.execution, t.firing, t.attempt) =
                   (s.run_id, s.execution, s.firing, s.attempt)
               AND t.kind IN ('timeout','cancel_grace','stall','run_stall')
         )
         SELECT * FROM settled ORDER BY run_id, execution, firing, attempt",
    )
    .bind(shards)
    .bind(machines)
    .bind(limit)
    .fetch_all(&mut **tx)
    .await?;
    let count = steps.len();
    for (run_id, execution, firing, attempt, class, once) in steps {
        let loss = StepLoss {
            run_id,
            execution,
            firing,
            attempt,
            class,
            once,
        };
        enqueue_step_loss(tx, loss).await?;
    }
    Ok(count)
}

struct StepLoss {
    run_id: Uuid,
    execution: i32,
    firing: i64,
    attempt: i32,
    class: String,
    once: Option<i64>,
}

async fn enqueue_step_loss(
    tx: &mut Transaction<'_, Postgres>,
    loss: StepLoss,
) -> Result<(), sqlx::Error> {
    assert!(
        !loss.class.is_empty(),
        "settled steps always carry a loss class"
    );
    let key = format!("step:{}:{}:{}", loss.execution, loss.firing, loss.attempt);
    let recorded = match loss.once {
        Some(claim_no) => {
            let step = StepKey {
                run_id: loss.run_id,
                execution: loss.execution,
                firing: loss.firing,
                attempt: loss.attempt,
            };
            effect_receipt::recorded(tx, step, claim_no).await?
        }
        None => None,
    };
    let body = match recorded {
        Some(body) => body,
        None => format!(
            "{{\"class\":\"{}\",\"execution\":{},\"firing\":{},\"attempt\":{}}}",
            loss.class, loss.execution, loss.firing, loss.attempt
        ),
    };
    if !enqueue_locked(tx, loss.run_id, &key, &body).await? {
        return Err(sqlx::Error::Protocol(
            "workspace_lost step inbox conflict".into(),
        ));
    }
    Ok(())
}

async fn settle_scopes(
    tx: &mut Transaction<'_, Postgres>,
    shards: &[i16],
    machines: &[&str],
    limit: Option<i64>,
) -> Result<usize, sqlx::Error> {
    let scopes = sqlx::query(
        "WITH targets AS (
             SELECT s.run_id, s.execution, s.scope, s.instance, s.machine, s.sandbox_ref,
                    s.state, r.status IN ('running','waiting-budget') AND r.execution = s.execution AS current_run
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
    .bind(shards)
    .bind(machines)
    .bind(limit)
    .fetch_all(&mut **tx)
    .await?;
    let count = scopes.len();
    for row in scopes {
        let state = row.try_get::<&str, _>("state")?;
        let current_run = row.try_get::<bool, _>("current_run")?;
        if state == "releasing" || !current_run {
            continue;
        }
        let loss = ScopeLoss {
            run_id: row.try_get("run_id")?,
            execution: row.try_get("execution")?,
            scope: row.try_get("scope")?,
            instance: row.try_get("instance")?,
            machine: row.try_get::<String, _>("machine")?,
            sandbox_ref: row.try_get::<Option<String>, _>("sandbox_ref")?,
        };
        enqueue_scope_loss(tx, loss).await?;
    }
    Ok(count)
}

struct ScopeLoss {
    run_id: Uuid,
    execution: i32,
    scope: i32,
    instance: i32,
    machine: String,
    sandbox_ref: Option<String>,
}

async fn enqueue_scope_loss(
    tx: &mut Transaction<'_, Postgres>,
    loss: ScopeLoss,
) -> Result<(), sqlx::Error> {
    assert!(
        !loss.machine.is_empty(),
        "lost scopes keep their machine id"
    );
    let key = format!(
        "scope:{}:{}:{}:lost",
        loss.execution, loss.scope, loss.instance
    );
    let body = serde_json::json!({
        "state": "failed",
        "scope": loss.scope,
        "execution": loss.execution,
        "instance": loss.instance,
        "machine": loss.machine,
        "sandbox_ref": loss.sandbox_ref,
        "class": "workspace_lost",
    })
    .to_string();
    if !enqueue_locked(tx, loss.run_id, &key, &body).await? {
        return Err(sqlx::Error::Protocol(
            "workspace_lost scope inbox conflict".into(),
        ));
    }
    Ok(())
}
