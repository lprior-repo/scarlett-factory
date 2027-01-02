use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use super::holds;
use super::types::ShardLease;

pub async fn pending(
    pool: &PgPool,
    lease: &ShardLease,
    limit: i64,
) -> Result<Vec<(Uuid, String)>, sqlx::Error> {
    let bounded = limit.clamp(0, 512);
    let rows = sqlx::query(
        "SELECT c.run_id, c.command
         FROM flow.run_control c
         JOIN flow.run r ON r.run_id = c.run_id
         JOIN flow.shard s ON s.shard = r.shard
         WHERE c.acknowledged_at IS NULL
           AND r.status IN ('running','waiting-budget')
           AND r.shard = $1
           AND r.engine_version = s.engine_version
           AND s.lease_no = $2
           AND s.lease_owner = $3
           AND s.lease_until > clock_timestamp()
         ORDER BY c.requested_at, c.run_id
         LIMIT $4",
    )
    .bind(lease.shard)
    .bind(lease.lease_no)
    .bind(&lease.owner)
    .bind(bounded)
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|row| Ok((row.try_get("run_id")?, row.try_get("command")?)))
        .collect()
}

async fn fence(
    tx: &mut Transaction<'_, Postgres>,
    lease: &ShardLease,
) -> Result<bool, sqlx::Error> {
    let live = sqlx::query(
        "SELECT lease_no = $2 AND lease_owner = $3
                AND COALESCE(lease_until > clock_timestamp(), false) AS live
         FROM flow.shard WHERE shard = $1 FOR SHARE",
    )
    .bind(lease.shard)
    .bind(lease.lease_no)
    .bind(&lease.owner)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(live.is_some_and(|row| row.try_get::<bool, _>("live").unwrap_or(false)))
}

pub async fn acknowledge(
    pool: &PgPool,
    lease: &ShardLease,
    commands: &[(Uuid, String)],
) -> Result<bool, sqlx::Error> {
    if commands.is_empty() || commands.len() > 512 {
        return Ok(true);
    }
    let mut tx = pool.begin().await?;
    if !fence(&mut tx, lease).await? {
        tx.rollback().await?;
        return Ok(false);
    }
    for (run, command) in commands {
        if !matches!(command.as_str(), "pause" | "unpause") {
            tx.rollback().await?;
            return Err(sqlx::Error::Protocol("unknown run control".into()));
        }
        let status = sqlx::query_scalar::<_, String>(
            "SELECT status FROM flow.run WHERE run_id = $1 FOR NO KEY UPDATE",
        )
        .bind(run)
        .fetch_optional(&mut *tx)
        .await?;
        match status.as_deref() {
            Some("running") | Some("waiting-budget") => {
                if command == "pause" {
                    holds::place(&mut tx, *run, holds::Reason::Paused).await?;
                } else {
                    holds::release(&mut tx, *run, holds::Reason::Paused).await?;
                }
                sqlx::query(
                    "UPDATE flow.run_control SET acknowledged_at = clock_timestamp()
                     WHERE run_id = $1 AND acknowledged_at IS NULL",
                )
                .bind(run)
                .execute(&mut *tx)
                .await?;
            }
            Some(_) | None => {
                sqlx::query("DELETE FROM flow.run_control WHERE run_id = $1")
                    .bind(run)
                    .execute(&mut *tx)
                    .await?;
            }
        }
    }
    if !fence(&mut tx, lease).await? {
        tx.rollback().await?;
        return Ok(false);
    }
    tx.commit().await?;
    Ok(true)
}
