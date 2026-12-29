use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Row, Transaction};

use super::types::{Lease, ShardLease};

pub fn for_project(project: &str) -> i16 {
    (Sha256::digest(project.as_bytes())[0] & 63) as i16
}

pub async fn claim(
    pool: &PgPool,
    shard: i16,
    owner: &str,
    versions: &[i32],
    ttl_ms: i64,
) -> Result<Option<ShardLease>, sqlx::Error> {
    if !(0..64).contains(&shard)
        || owner.is_empty()
        || owner.len() > 256
        || versions.is_empty()
        || ttl_ms <= 0
    {
        return Err(sqlx::Error::Protocol("invalid shard claim".to_owned()));
    }
    let mut tx = pool.begin().await?;
    let row = match sqlx::query(
        "SELECT lease_no, lease_owner, COALESCE(lease_until > clock_timestamp(), false) AS live FROM flow.shard
         WHERE shard = $1 FOR UPDATE NOWAIT",
    )
    .bind(shard)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(row) => row,
        Err(sqlx::Error::Database(error)) if error.code().as_deref() == Some("55P03") => {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    let Some(row) = row else {
        tx.rollback().await?;
        return Ok(None);
    };
    let live: bool = row.try_get("live")?;
    if live {
        tx.rollback().await?;
        return Ok(None);
    }
    let running: Vec<i32> = sqlx::query_scalar(
        "SELECT COALESCE(array_agg(DISTINCT engine_version ORDER BY engine_version), '{}')
         FROM flow.run WHERE shard = $1 AND status = 'running'",
    )
    .bind(shard)
    .fetch_one(&mut *tx)
    .await?;
    if running.iter().any(|version| !versions.contains(version)) {
        tx.rollback().await?;
        return Ok(None);
    }
    let lease_no: i64 = row.try_get("lease_no")?;
    let next_no = lease_no
        .checked_add(1)
        .ok_or_else(|| sqlx::Error::Protocol("shard lease overflow".to_owned()))?;
    sqlx::query(
        "UPDATE flow.shard
         SET lease_no = $2, lease_owner = $3,
             lease_until = clock_timestamp() + ($4::bigint * interval '1 millisecond'), versions = $5
         WHERE shard = $1",
    )
    .bind(shard)
    .bind(next_no)
    .bind(owner)
    .bind(ttl_ms)
    .bind(versions)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Some(ShardLease {
        shard,
        lease_no: next_no,
        owner: owner.to_owned(),
    }))
}

pub async fn renew(pool: &PgPool, lease: &ShardLease, ttl_ms: i64) -> Result<bool, sqlx::Error> {
    if !(0..64).contains(&lease.shard) || lease.owner.is_empty() || ttl_ms <= 0 {
        return Ok(false);
    }
    let mut tx = pool.begin().await?;
    let locked = match sqlx::query(
        "SELECT 1 FROM flow.shard
         WHERE shard = $1 AND lease_no = $2 AND lease_owner = $3
           AND COALESCE(lease_until > clock_timestamp(), false)
         FOR NO KEY UPDATE NOWAIT",
    )
    .bind(lease.shard)
    .bind(lease.lease_no)
    .bind(&lease.owner)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(row) => row.is_some(),
        Err(sqlx::Error::Database(error)) if error.code().as_deref() == Some("55P03") => false,
        Err(error) => return Err(error),
    };
    if !locked {
        tx.rollback().await?;
        return Ok(false);
    }
    let result = sqlx::query(
        "UPDATE flow.shard
         SET lease_until = clock_timestamp() + ($4::bigint * interval '1 millisecond')
         WHERE shard = $1 AND lease_no = $2 AND lease_owner = $3
           AND COALESCE(lease_until > clock_timestamp(), false)",
    )
    .bind(lease.shard)
    .bind(lease.lease_no)
    .bind(&lease.owner)
    .bind(ttl_ms)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(result.rows_affected() == 1)
}

pub async fn fence(
    tx: &mut Transaction<'_, Postgres>,
    lease: &ShardLease,
) -> Result<bool, sqlx::Error> {
    let row = sqlx::query(
        "SELECT lease_no, lease_owner, COALESCE(lease_until > clock_timestamp(), false) AS live FROM flow.shard
         WHERE shard = $1 FOR SHARE",
    )
    .bind(lease.shard)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = row else { return Ok(false) };
    let lease_no: i64 = row.try_get("lease_no")?;
    let owner: Option<String> = row.try_get("lease_owner")?;
    let live: bool = row.try_get("live")?;
    Ok(lease_no == lease.lease_no && owner.as_deref() == Some(lease.owner.as_str()) && live)
}

pub async fn live(pool: &PgPool, lease: &ShardLease) -> Result<Vec<Lease>, sqlx::Error> {
    sqlx::query(
        "SELECT r.run_id, r.shard, r.execution, r.next_seq, r.graph_digest,
                r.engine_version, s.lease_no
         FROM flow.run r JOIN flow.shard s ON s.shard = r.shard
         WHERE r.shard = $1 AND r.status = 'running'
           AND s.lease_no = $2 AND s.lease_owner = $3
           AND COALESCE(s.lease_until > clock_timestamp(), false)
         ORDER BY r.run_id",
    )
    .bind(lease.shard)
    .bind(lease.lease_no)
    .bind(&lease.owner)
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(|row| {
        Ok(Lease {
            shard: row.try_get("shard")?,
            run_id: row.try_get("run_id")?,
            execution: row.try_get("execution")?,
            next_seq: row.try_get("next_seq")?,
            lease_no: row.try_get("lease_no")?,
            owner: lease.owner.clone(),
            digest: row.try_get("graph_digest")?,
            version: row.try_get("engine_version")?,
        })
    })
    .collect()
}
