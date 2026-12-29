use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::codec::pack;

pub async fn lost(pool: &PgPool, machine: &str, limit: i64) -> Result<usize, sqlx::Error> {
    if machine.is_empty() || limit <= 0 {
        return Ok(0);
    }
    let mut tx = pool.begin().await?;
    let shards = sqlx::query(
        "SELECT sh.shard
         FROM flow.shard sh
         WHERE sh.shard IN (
             SELECT s.shard FROM flow.step s
             WHERE s.machine = $1 AND s.queue <> 'wait'
               AND s.state IN ('queued', 'running')
             UNION
             SELECT sc.shard FROM flow.scope sc
             WHERE sc.machine = $1 AND sc.state IN ('acquiring', 'held', 'releasing')
         )
         ORDER BY sh.shard
         FOR UPDATE",
    )
    .bind(machine)
    .fetch_all(&mut *tx)
    .await?;
    let shard_ids: Vec<i16> = shards
        .iter()
        .map(|row| row.try_get("shard"))
        .collect::<Result<_, _>>()?;
    if shard_ids.is_empty() {
        tx.commit().await?;
        return Ok(0);
    }
    let rows = sqlx::query(
        "SELECT s.run_id, s.execution, s.firing, s.attempt, s.shard
         FROM flow.step s
         WHERE s.shard = ANY($1) AND s.machine = $2
           AND s.queue <> 'wait'
           AND s.state IN ('queued', 'running')
         ORDER BY s.run_id, s.execution, s.firing, s.attempt
         LIMIT $3
         FOR UPDATE",
    )
    .bind(&shard_ids)
    .bind(machine)
    .bind(limit)
    .fetch_all(&mut *tx)
    .await?;
    let mut settled = 0usize;
    for row in rows {
        let run_id: Uuid = row.try_get("run_id")?;
        let execution: i32 = row.try_get("execution")?;
        let firing: i64 = row.try_get("firing")?;
        let attempt: i32 = row.try_get("attempt")?;
        let shard: i16 = row.try_get("shard")?;
        let changed = sqlx::query(
            "UPDATE flow.step
             SET state = 'done', claim_no = claim_no + 1, local_lease = NULL,
                 claimed_by = NULL, claim_until = NULL
             WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4
               AND shard = $5 AND machine = $6 AND queue <> 'wait'
               AND state IN ('queued', 'running')",
        )
        .bind(run_id)
        .bind(execution)
        .bind(firing)
        .bind(attempt)
        .bind(shard)
        .bind(machine)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if changed != 1 {
            continue;
        }
        let key = format!("step:{execution}:{firing}:{attempt}");
        let body = pack(&format!(
            "{{\"class\":\"workspace_lost\",\"execution\":{execution},\"firing\":{firing},\"attempt\":{attempt}}}"
        ))?;
        sqlx::query(
            "INSERT INTO flow.inbox (shard, run_id, dedupe_key, body)
             VALUES ($1, $2, $3, $4) ON CONFLICT (run_id, dedupe_key) DO NOTHING",
        )
        .bind(shard)
        .bind(run_id)
        .bind(key)
        .bind(body)
        .execute(&mut *tx)
        .await?;
        settled += 1;
    }
    let remaining = limit.saturating_sub(settled as i64);
    if remaining > 0 {
        let scopes = sqlx::query(
            "SELECT sc.run_id, sc.execution, sc.scope, sc.shard, sc.claim_no
             FROM flow.scope sc
             WHERE sc.shard = ANY($1) AND sc.machine = $2
               AND sc.state IN ('acquiring', 'held', 'releasing')
               AND NOT EXISTS (
                   SELECT 1 FROM flow.step pending
                   WHERE pending.run_id = sc.run_id
                     AND pending.shard = sc.shard
                     AND pending.execution = sc.execution
                     AND pending.machine = sc.machine
                     AND pending.queue <> 'wait'
                     AND pending.state IN ('queued', 'running')
               )
             ORDER BY sc.run_id, sc.execution, sc.scope
             LIMIT $3
             FOR UPDATE",
        )
        .bind(&shard_ids)
        .bind(machine)
        .bind(remaining)
        .fetch_all(&mut *tx)
        .await?;
        for row in scopes {
            let run_id: Uuid = row.try_get("run_id")?;
            let execution: i32 = row.try_get("execution")?;
            let scope: i32 = row.try_get("scope")?;
            let shard: i16 = row.try_get("shard")?;
            let claim_no: i64 = row.try_get("claim_no")?;
            let terminal: bool =
                sqlx::query_scalar("SELECT status <> 'running' FROM flow.run WHERE run_id = $1")
                    .bind(run_id)
                    .fetch_one(&mut *tx)
                    .await?;
            let changed = sqlx::query(
                "UPDATE flow.scope
                 SET state = 'failed', machine = NULL, sandbox_ref = NULL,
                     claim_no = claim_no + 1, claimed_by = NULL, claim_until = NULL
                 WHERE run_id = $1 AND execution = $2 AND scope = $3
                   AND shard = $4 AND machine = $5 AND state IN ('acquiring', 'held', 'releasing')",
            )
            .bind(run_id)
            .bind(execution)
            .bind(scope)
            .bind(shard)
            .bind(machine)
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if changed != 1 {
                continue;
            }
            let new_claim_no = claim_no
                .checked_add(1)
                .ok_or_else(|| sqlx::Error::Protocol("scope claim overflow".into()))?;
            let key = format!("scope:{execution}:{scope}:{new_claim_no}");
            if terminal {
                settled += 1;
                continue;
            }
            let body = pack("{\"state\":\"failed\",\"class\":\"workspace_lost\"}")?;
            sqlx::query(
                "INSERT INTO flow.inbox (shard, run_id, dedupe_key, body)
                 VALUES ($1, $2, $3, $4) ON CONFLICT (run_id, dedupe_key) DO NOTHING",
            )
            .bind(shard)
            .bind(run_id)
            .bind(key)
            .bind(body)
            .execute(&mut *tx)
            .await?;
            settled += 1;
        }
    }
    tx.commit().await?;
    Ok(settled)
}
