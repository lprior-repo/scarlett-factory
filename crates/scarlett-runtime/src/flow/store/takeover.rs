use sqlx::{PgPool, Postgres, Transaction};

use super::{expiry, shard, types::ShardLease};

pub(super) async fn recover_in(
    tx: &mut Transaction<'_, Postgres>,
    lease: &ShardLease,
    limit: i64,
) -> Result<(u64, bool), sqlx::Error> {
    assert!(!lease.owner.is_empty(), "takeover lease carries an owner");
    assert!(
        lease.lease_no > 0 && lease.shard >= 0,
        "takeover lease is well formed"
    );
    let page = expiry::resolve(tx, Some(lease), limit).await?;
    if !shard::fence(tx, lease).await? {
        return Err(sqlx::Error::Protocol(
            "shard expired during takeover".into(),
        ));
    }
    assert!(
        limit <= 0
            || page.0
                <= match u64::try_from(limit) {
                    Ok(v) => v,
                    Err(_) => panic!("limit exceeds u64 range"),
                },
        "recovered pages respect the limit"
    );
    Ok(page)
}

pub async fn recover(pool: &PgPool, lease: &ShardLease, limit: i64) -> Result<u64, sqlx::Error> {
    if lease.owner.is_empty() || lease.lease_no <= 0 || lease.shard < 0 {
        return Err(sqlx::Error::Protocol("invalid shard lease".into()));
    }
    if limit <= 0 {
        return Ok(0);
    }
    assert!(limit > 0, "takeover limit is positive after the guard");
    let mut tx = pool.begin().await?;
    if !shard::fence(&mut tx, lease).await? {
        tx.rollback().await?;
        return Ok(0);
    }
    let (count, _) = recover_in(&mut tx, lease, limit).await?;
    assert!(
        count
            <= match u64::try_from(limit) {
                Ok(v) => v,
                Err(_) => panic!("limit exceeds u64 range"),
            },
        "takeover count respects the limit"
    );
    tx.commit().await?;
    Ok(count)
}
