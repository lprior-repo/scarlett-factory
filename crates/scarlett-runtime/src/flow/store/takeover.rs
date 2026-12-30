use sqlx::{PgPool, Postgres, Transaction};

use super::{expiry, shard, types::ShardLease};

pub(super) async fn recover_in(
    tx: &mut Transaction<'_, Postgres>,
    lease: &ShardLease,
    limit: i64,
) -> Result<u64, sqlx::Error> {
    if limit <= 0 {
        return Ok(0);
    }

    let count = expiry::resolve(tx, Some(lease), limit).await?;
    if count > 0 && !shard::fence(tx, lease).await? {
        return Err(sqlx::Error::Protocol("shard expired during takeover".into()));
    }
    Ok(count)
}

pub async fn recover(pool: &PgPool, lease: &ShardLease, limit: i64) -> Result<u64, sqlx::Error> {
    if lease.owner.is_empty() || lease.lease_no <= 0 || lease.shard < 0 {
        return Err(sqlx::Error::Protocol("invalid shard lease".into()));
    }
    if limit <= 0 {
        return Ok(0);
    }

    let mut tx = pool.begin().await?;
    if !shard::fence(&mut tx, lease).await? {
        tx.rollback().await?;
        return Ok(0);
    }
    let count = recover_in(&mut tx, lease, limit).await?;
    tx.commit().await?;
    Ok(count)
}
