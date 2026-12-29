use sqlx::{PgPool, Row};

use super::history;
use super::snapshots;
use super::types::{Lease, Record};

pub struct Cold {
    pub snapshot: Option<Vec<u8>>,
    pub next_seq: i64,
    pub tail: Vec<Record>,
}

pub async fn load(pool: &PgPool, lease: &Lease) -> Result<Cold, sqlx::Error> {
    let shard = sqlx::query(
        "SELECT lease_no, lease_owner, lease_until > now() AS live, $2 = ANY(versions) AS supported
         FROM flow.shard WHERE shard = $1",
    )
    .bind(lease.shard)
    .bind(lease.version)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| sqlx::Error::Protocol("missing shard".to_owned()))?;
    let lease_no: i64 = shard.try_get("lease_no")?;
    let owner: Option<String> = shard.try_get("lease_owner")?;
    let live: bool = shard.try_get("live")?;
    let supported: bool = shard.try_get("supported")?;
    if lease_no != lease.lease_no
        || owner.as_deref() != Some(lease.owner.as_str())
        || !live
        || !supported
    {
        return Err(sqlx::Error::Protocol("stale shard lease".to_owned()));
    }

    let snapshot = snapshots::load(pool, lease).await?;
    let next_seq = snapshot.as_ref().map_or(0, |value| value.next_seq);
    let snapshot_bytes = snapshot.as_ref().map_or(0, |value| value.log_bytes);
    let tail = history::recovery_tail(pool, lease, next_seq, snapshot_bytes).await?;
    let published = sqlx::query(
        "SELECT lease_no, lease_owner, lease_until > now() AS live, $2 = ANY(versions) AS supported
         FROM flow.shard WHERE shard = $1",
    )
    .bind(lease.shard)
    .bind(lease.version)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| sqlx::Error::Protocol("missing shard".to_owned()))?;
    let published_no: i64 = published.try_get("lease_no")?;
    let published_owner: Option<String> = published.try_get("lease_owner")?;
    let published_live: bool = published.try_get("live")?;
    let published_supported: bool = published.try_get("supported")?;
    if published_no != lease.lease_no
        || published_owner.as_deref() != Some(lease.owner.as_str())
        || !published_live
        || !published_supported
    {
        return Err(sqlx::Error::Protocol(
            "shard publication changed".to_owned(),
        ));
    }
    Ok(Cold {
        snapshot: snapshot.map(|value| value.state),
        next_seq,
        tail,
    })
}
