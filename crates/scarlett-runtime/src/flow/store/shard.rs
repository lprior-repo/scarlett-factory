use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Row, Transaction};

use super::types::{Lease, ShardLease};

pub fn for_project(project: &str) -> i16 {
    let digest = Sha256::digest(project.as_bytes());
    let first = match digest.first().copied() {
        Some(byte) => byte,
        None => 0,
    };
    let shard = match i16::try_from(first & 63) {
        Ok(value) => value,
        Err(_) => 0,
    };
    shard
}

const MAX_TTL_MS: i64 = 30_000;

const MAX_CLAIM_TAKEOVER_PAGES: usize = 16;

fn claim_valid(shard: i16, owner: &str, versions: &[i32], ttl_ms: i64) -> bool {
    shard >= 0
        && !owner.is_empty()
        && owner.len() <= 256
        && !versions.is_empty()
        && ttl_ms > 0
        && ttl_ms <= MAX_TTL_MS
}

async fn claim_recover_bounded(
    tx: &mut Transaction<'_, Postgres>,
    lease: &ShardLease,
    ttl_ms: i64,
) -> Result<(), sqlx::Error> {
    let deadline = match u64::try_from(ttl_ms / 2) {
        Ok(half_ms) => Instant::now() + Duration::from_millis(half_ms),
        Err(_) => Instant::now(),
    };
    for _ in 0..MAX_CLAIM_TAKEOVER_PAGES {
        if Instant::now() >= deadline {
            break;
        }
        let (_, more) = super::takeover::recover_in(tx, lease, 512).await?;
        if !more {
            break;
        }
    }
    Ok(())
}
pub async fn claim(
    pool: &PgPool,
    shard: i16,
    owner: &str,
    versions: &[i32],
    ttl_ms: i64,
) -> Result<Option<ShardLease>, sqlx::Error> {
    if owner.contains('\0') {
        return Err(sqlx::Error::Protocol(
            "owner_id contains a NUL character".to_owned(),
        ));
    }
    if !claim_valid(shard, owner, versions, ttl_ms) {
        return Err(sqlx::Error::Protocol("invalid shard claim".to_owned()));
    }
    let mut tx = pool.begin().await?;
    let lease_no: Option<i64> = sqlx::query_scalar(
        "SELECT lease_no FROM flow.shard
         WHERE shard = $1 AND engine_version > 0 AND engine_version = ANY($2)
           AND (lease_until IS NULL OR lease_until <= clock_timestamp())
         FOR UPDATE SKIP LOCKED",
    )
    .bind(shard)
    .bind(versions)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(lease_no) = lease_no else {
        tx.rollback().await?;
        return Ok(None);
    };
    let next_no = lease_no
        .checked_add(1)
        .ok_or_else(|| sqlx::Error::Protocol("shard lease overflow".to_owned()))?;
    sqlx::query(
        "UPDATE flow.shard
         SET lease_no = $2, lease_owner = $3,
             lease_until = clock_timestamp() + ($4::bigint * interval '1 millisecond')
         WHERE shard = $1",
    )
    .bind(shard)
    .bind(next_no)
    .bind(owner)
    .bind(ttl_ms)
    .execute(&mut *tx)
    .await?;
    let lease = ShardLease {
        shard,
        lease_no: next_no,
        owner: owner.to_owned(),
    };
    claim_recover_bounded(&mut tx, &lease, ttl_ms).await?;
    tx.commit().await?;
    Ok(Some(lease))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenewOutcome {
    Renewed,
    Busy,
    Lost,
}

pub async fn renew(pool: &PgPool, lease: &ShardLease, ttl_ms: i64) -> Result<bool, sqlx::Error> {
    Ok(renew_outcome(pool, lease, ttl_ms).await? == RenewOutcome::Renewed)
}

pub async fn renew_outcome(
    pool: &PgPool,
    lease: &ShardLease,
    ttl_ms: i64,
) -> Result<RenewOutcome, sqlx::Error> {
    if lease.shard < 0 || lease.owner.is_empty() || ttl_ms <= 0 || ttl_ms > MAX_TTL_MS {
        return Ok(RenewOutcome::Lost);
    }
    let mut tx = pool.begin().await?;
    let locked = renew_locked(&mut tx, lease).await?;
    if locked != RenewOutcome::Renewed {
        tx.rollback().await?;
        return Ok(locked);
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
    Ok(if result.rows_affected() == 1 {
        RenewOutcome::Renewed
    } else {
        RenewOutcome::Lost
    })
}

async fn renew_locked(
    tx: &mut Transaction<'_, Postgres>,
    lease: &ShardLease,
) -> Result<RenewOutcome, sqlx::Error> {
    let locked = match sqlx::query(
        "SELECT 1 FROM flow.shard
         WHERE shard = $1 AND lease_no = $2 AND lease_owner = $3
           AND COALESCE(lease_until > clock_timestamp(), false)
         FOR NO KEY UPDATE NOWAIT",
    )
    .bind(lease.shard)
    .bind(lease.lease_no)
    .bind(&lease.owner)
    .fetch_optional(&mut **tx)
    .await
    {
        Ok(row) => {
            if row.is_some() {
                RenewOutcome::Renewed
            } else {
                RenewOutcome::Lost
            }
        }
        Err(sqlx::Error::Database(error)) if error.code().as_deref() == Some("55P03") => {
            RenewOutcome::Busy
        }
        Err(error) => return Err(error),
    };
    Ok(locked)
}

pub async fn provision(pool: &PgPool, version: i32) -> Result<Vec<i16>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let shards = provision_in(&mut tx, version).await?;
    tx.commit().await?;
    Ok(shards)
}

pub async fn set_accepting(
    pool: &PgPool,
    version: i32,
    accepting: bool,
) -> Result<bool, sqlx::Error> {
    if version <= 0 {
        return Ok(false);
    }
    let mut tx = pool.begin().await?;
    let provisioned: bool = sqlx::query_scalar(
        "SELECT count(*) = 64 FROM (
             SELECT shard FROM flow.shard
             WHERE engine_version = $1 ORDER BY shard FOR NO KEY UPDATE
         ) AS locked",
    )
    .bind(version)
    .fetch_one(&mut *tx)
    .await?;
    if !provisioned {
        tx.rollback().await?;
        return Ok(false);
    }
    if !accepting {
        let running: bool = sqlx::query_scalar(
            "SELECT EXISTS (
                 SELECT 1 FROM flow.run r JOIN flow.shard s USING (shard)
                 WHERE s.engine_version = $1 AND r.status IN ('running','waiting-budget')
             )",
        )
        .bind(version)
        .fetch_one(&mut *tx)
        .await?;
        if running {
            tx.rollback().await?;
            return Ok(false);
        }
    }
    sqlx::query(
        "UPDATE flow.shard SET accepting = $2
         WHERE engine_version = $1 AND accepting <> $2",
    )
    .bind(version)
    .bind(accepting)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

async fn provision_in(
    tx: &mut Transaction<'_, Postgres>,
    version: i32,
) -> Result<Vec<i16>, sqlx::Error> {
    if version <= 0 {
        return Err(sqlx::Error::Protocol("invalid engine version".into()));
    }
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended('scarlett.flow.shard.provision', 0))",
    )
    .execute(&mut **tx)
    .await?;
    let shards: Vec<i16> =
        sqlx::query_scalar("SELECT shard FROM flow.shard WHERE engine_version = $1 ORDER BY slot")
            .bind(version)
            .fetch_all(&mut **tx)
            .await?;
    match shards.len() {
        64 => {
            return Ok(shards);
        }
        0 => {}
        _ => {
            return Err(sqlx::Error::Protocol(
                "incomplete shard provisioning".into(),
            ));
        }
    }
    let last: i16 =
        sqlx::query_scalar("SELECT coalesce(max(shard), (-1)::smallint) FROM flow.shard")
            .fetch_one(&mut **tx)
            .await?;
    let end = last
        .checked_add(64)
        .ok_or_else(|| sqlx::Error::Protocol("shard ID space exhausted".into()))?;
    sqlx::query(
        "INSERT INTO flow.shard (shard, slot, engine_version)
         SELECT $1::smallint + n, n - 1, $2 FROM generate_series(1, 64) AS slots(n)",
    )
    .bind(last)
    .bind(version)
    .execute(&mut **tx)
    .await?;
    let created: Vec<i16> = (last + 1..=end).collect();
    Ok(created)
}

pub(super) async fn for_version(
    tx: &mut Transaction<'_, Postgres>,
    slot: i16,
    version: i32,
) -> Result<i16, sqlx::Error> {
    let shard =
        sqlx::query_scalar("SELECT shard FROM flow.shard WHERE slot = $1 AND engine_version = $2")
            .bind(slot)
            .bind(version)
            .fetch_optional(&mut **tx)
            .await?;
    match shard {
        Some(id) => Ok(id),
        None => {
            if slot < 0 || slot >= 64 {
                return Err(sqlx::Error::Protocol("shard slot out of range".into()));
            }
            let slot_index = match usize::try_from(slot) {
                Ok(index) => index,
                Err(_) => {
                    return Err(sqlx::Error::Protocol("shard slot out of range".into()));
                }
            };
            let provisioned = provision_in(tx, version).await?;
            let found = match provisioned.get(slot_index) {
                Some(value) => *value,
                None => {
                    return Err(sqlx::Error::Protocol("shard slot out of range".into()));
                }
            };
            Ok(found)
        }
    }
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
    let owner_matches = match &owner {
        Some(value) => value == &lease.owner,
        None => false,
    };
    Ok(lease_no == lease.lease_no && owner_matches && live)
}

pub async fn live(pool: &PgPool, lease: &ShardLease) -> Result<Vec<Lease>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT r.run_id, r.shard, r.execution, r.next_seq, r.graph_digest,
                r.engine_version, s.lease_no
         FROM flow.run r JOIN flow.shard s USING (shard, engine_version)
         WHERE r.shard = $1 AND r.status IN ('running','waiting-budget')
           AND s.lease_no = $2 AND s.lease_owner = $3
           AND COALESCE(s.lease_until > clock_timestamp(), false)
           AND NOT (r.execution = 0 AND r.next_seq = 0
                    AND EXISTS (SELECT 1 FROM flow.hold p WHERE p.run_id = r.run_id))
         ORDER BY r.run_id",
    )
    .bind(lease.shard)
    .bind(lease.lease_no)
    .bind(&lease.owner)
    .fetch_all(pool)
    .await?;
    rows.into_iter()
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
