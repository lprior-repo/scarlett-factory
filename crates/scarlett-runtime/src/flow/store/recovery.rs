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
    if lease.version < 0 || lease.next_seq < 0 || lease.execution < 0 {
        return Err(sqlx::Error::Protocol("record bounds".to_owned()));
    }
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

struct SnapshotParts {
    state: Option<Vec<u8>>,
    next_seq: i64,
    log_bytes: i64,
}

fn split_snapshot(snapshot: Option<snapshots::Snapshot>) -> Result<SnapshotParts, sqlx::Error> {
    let next_seq = snapshot.as_ref().map_or(0, |value| value.next_seq);
    let log_bytes = snapshot.as_ref().map_or(0, |value| value.log_bytes);
    if next_seq < 0 || log_bytes < 0 {
        return Err(sqlx::Error::Protocol("record bounds".to_owned()));
    }
    Ok(SnapshotParts {
        state: snapshot.map(|value| value.state),
        next_seq,
        log_bytes,
    })
}

pub async fn load(pool: &PgPool, lease: &Lease) -> Result<Cold, sqlx::Error> {
    if !current(pool, lease).await? {
        return Err(sqlx::Error::Protocol("stale shard lease".to_owned()));
    }
    let snapshot = snapshots::load(pool, lease).await?;
    let parts = split_snapshot(snapshot)?;
    if parts.next_seq > lease.next_seq {
        return Err(sqlx::Error::Protocol("record bounds".to_owned()));
    }
    let tail = history::recovery_tail(pool, lease, parts.next_seq, parts.log_bytes).await?;
    if !current(pool, lease).await? {
        return Err(sqlx::Error::Protocol(
            "shard publication changed".to_owned(),
        ));
    }
    Ok(Cold {
        snapshot: parts.state,
        next_seq: parts.next_seq,
        tail,
    })
}
