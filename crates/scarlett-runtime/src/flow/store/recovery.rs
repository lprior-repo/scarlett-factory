use sqlx::PgPool;

use super::history;
use super::snapshots;
use super::types::{Lease, Record};

pub struct Cold {
    pub snapshot: Option<Vec<u8>>,
    pub next_seq: i64,
    pub tail: Vec<Record>,
}

async fn current(pool: &PgPool, lease: &Lease) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT coalesce(lease_no = $2 AND lease_owner = $3 AND lease_until > now()
                         AND engine_version = $4, false)
         FROM flow.shard WHERE shard = $1",
    )
    .bind(lease.shard)
    .bind(lease.lease_no)
    .bind(&lease.owner)
    .bind(lease.version)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| sqlx::Error::Protocol("missing shard".to_owned()))
}

pub async fn load(pool: &PgPool, lease: &Lease) -> Result<Cold, sqlx::Error> {
    if !current(pool, lease).await? {
        return Err(sqlx::Error::Protocol("stale shard lease".to_owned()));
    }

    let snapshot = snapshots::load(pool, lease).await?;
    let next_seq = snapshot.as_ref().map_or(0, |value| value.next_seq);
    let snapshot_bytes = snapshot.as_ref().map_or(0, |value| value.log_bytes);
    let tail = history::recovery_tail(pool, lease, next_seq, snapshot_bytes).await?;
    if !current(pool, lease).await? {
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
