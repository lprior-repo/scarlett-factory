use std::collections::HashSet;

use sqlx::PgPool;
use uuid::Uuid;

use super::{
    codec, shard, turn,
    types::{Lease, Save, ShardLease},
};

#[derive(Debug, Default, PartialEq, Eq)]
pub struct GroupResult {
    pub saved: Vec<Uuid>,
    pub halted: Vec<Uuid>,
    pub commits: u64,
    pub stale: Vec<Uuid>,
    pub refresh: Vec<Uuid>,
}

fn protocol(error: &sqlx::Error) -> Option<&str> {
    match error {
        sqlx::Error::Protocol(message) => Some(message.as_str()),
        _ => None,
    }
}

fn refresh_error(error: &sqlx::Error) -> bool {
    matches!(
        protocol(error),
        Some(
            "budget_conflict"
                | "terminal save has unapplied inbox messages"
                | "fired timer mismatch"
                | "completion run mismatch"
                | "completion mismatch"
                | "scope acquisition conflict"
                | "scope release conflict"
                | "step signal target missing or inactive"
        )
    )
}

fn deterministic(error: &sqlx::Error) -> bool {
    let Some(message) = protocol(error) else {
        return false;
    };
    matches!(
        message,
        "negative budget reserve"
            | "invalid applied inbox id"
            | "invalid record origin"
            | "invalid terminal status"
            | "terminal save contains new work"
            | "restart save contains new work"
            | "terminal or restart save contains new work"
            | "finish and restart are mutually exclusive"
            | "execution limit exceeded"
            | "codec encoded records too large"
            | "invalid step"
            | "invalid timer"
            | "invalid scope transition"
            | "scope field too large"
            | "effect limit exceeded"
            | "turn bounds exceeded"
            | "log bounds exceeded"
            | "log byte overflow"
            | "record count overflow"
            | "sequence overflow"
            | "duplicate run in batch"
            | "invalid batch size"
            | "run missing"
            | "turn must contain a record"
            | "duplicate inbox acknowledgement"
            | "reversed inbox acknowledgements"
            | "execution record limit exceeded"
            | "snapshot totals length mismatch"
            | "invalid snapshot bounds"
            | "incomplete snapshot cadence row"
            | "inbox acknowledgement mismatch"
            | "effect batch too large"
            | "duplicate local dispatch key"
            | "step payload exceeds limit"
            | "wait step cannot be local"
            | "local dispatch key is not a step"
            | "step insert count mismatch"
            | "invalid execution"
            | "invalid step signal"
            | "duplicate step signal"
            | "duplicate completion"
            | "invalid completion claim"
            | "inbox dedupe collision"
    ) || message.starts_with("invalid JSON")
        || message.starts_with("JSON payload exceeds")
}

fn ambiguous(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::Database(db) => db.code().is_none_or(|code| {
            code.starts_with("08") || matches!(code.as_ref(), "40003" | "57P01" | "57P02")
        }),
        _ => true,
    }
}

fn authority(lease: &Lease) -> (i16, i64, &str) {
    (lease.shard, lease.lease_no, &lease.owner)
}

async fn revoke(
    pool: &PgPool,
    leases: &HashSet<(i16, i64, &str)>,
    error: sqlx::Error,
) -> sqlx::Error {
    let mut shards = Vec::with_capacity(leases.len());
    let mut lease_nos = Vec::with_capacity(leases.len());
    let mut owners = Vec::with_capacity(leases.len());
    for &(shard, lease_no, owner) in leases {
        shards.push(shard);
        lease_nos.push(lease_no);
        owners.push(owner);
    }
    let expired = sqlx::query(
        "WITH locked AS MATERIALIZED (
             SELECT s.shard FROM flow.shard s
             JOIN UNNEST($1::smallint[], $2::bigint[], $3::text[]) AS v(shard, lease_no, lease_owner)
               USING (shard, lease_no, lease_owner)
             WHERE s.lease_until > clock_timestamp()
             ORDER BY s.shard FOR NO KEY UPDATE OF s
         )
         UPDATE flow.shard s SET lease_until = clock_timestamp()
         FROM locked WHERE s.shard = locked.shard",
    )
    .bind(&shards)
    .bind(&lease_nos)
    .bind(&owners)
    .execute(pool)
    .await;
    match expired {
        Ok(_) => error,
        Err(expiry) => sqlx::Error::Protocol(format!("{error}; lease revocation failed: {expiry}")),
    }
}

pub(crate) async fn halt(pool: &PgPool, lease: &Lease, reason: &str) -> Result<bool, sqlx::Error> {
    match halt_fenced(pool, lease, reason).await {
        Err(error) if ambiguous(&error) => {
            Err(revoke(pool, &HashSet::from([authority(lease)]), error).await)
        }
        result => result,
    }
}

async fn halt_fenced(pool: &PgPool, lease: &Lease, reason: &str) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let fence = ShardLease {
        shard: lease.shard,
        lease_no: lease.lease_no,
        owner: lease.owner.clone(),
    };
    if !shard::fence(&mut tx, &fence).await? {
        tx.rollback().await?;
        return Ok(false);
    }
    halt_locked(
        tx,
        lease,
        fence,
        serde_json::json!({"error": reason}).to_string(),
    )
    .await
}

pub(super) async fn halt_locked(
    mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
    lease: &Lease,
    fence: ShardLease,
    result: String,
) -> Result<bool, sqlx::Error> {
    let locked = sqlx::query_scalar::<_, Uuid>(
        "SELECT r.run_id FROM flow.run c
         JOIN flow.run r ON r.run_id IN (c.run_id, c.parent_run) AND r.project_id = c.project_id
         WHERE c.run_id = $1 AND r.status = 'running'
         ORDER BY r.run_id FOR NO KEY UPDATE OF r",
    )
    .bind(lease.run_id)
    .fetch_all(&mut *tx)
    .await?;
    let changed = sqlx::query(
        "UPDATE flow.run r SET status = 'halted', result = $1, finished_at = clock_timestamp()
         FROM flow.shard s
         WHERE r.run_id = $2 AND r.shard = $3 AND r.execution = $4 AND r.next_seq = $5
           AND r.engine_version = $6 AND r.graph_digest = $7 AND r.status = 'running'
           AND s.shard = r.shard AND r.engine_version = s.engine_version",
    )
    .bind(codec::pack(&result)?)
    .bind(lease.run_id)
    .bind(lease.shard)
    .bind(lease.execution)
    .bind(lease.next_seq)
    .bind(lease.version)
    .bind(&lease.digest)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        == 1;
    if !changed {
        tx.rollback().await?;
        return Ok(false);
    }
    super::effects::write(
        &mut tx,
        lease,
        &Save {
            finish: Some(("halted".to_owned(), result)),
            ..Save::default()
        },
    )
    .await?;
    if let Some(parent) = locked.into_iter().find(|id| *id != lease.run_id) {
        super::inbox::wake_parent(&mut tx, parent, lease.run_id, "halted").await?;
    }
    if !shard::fence(&mut tx, &fence).await? {
        tx.rollback().await?;
        return Ok(false);
    }
    tx.commit().await?;
    Ok(true)
}

async fn isolate(
    pool: &PgPool,
    batch: &[(&Lease, &Save)],
    out: &mut GroupResult,
) -> Result<(), sqlx::Error> {
    if batch.is_empty() {
        return Ok(());
    }
    match turn::save_batch(pool, batch).await {
        Ok(true) => {
            out.saved
                .extend(batch.iter().map(|(lease, _)| lease.run_id));
            out.commits += 1;
            return Ok(());
        }
        Ok(false) => {
            if batch.len() == 1 {
                out.stale.push(batch[0].0.run_id);
                return Ok(());
            }
        }
        Err(error) if refresh_error(&error) => {
            if batch.len() == 1 {
                out.refresh.push(batch[0].0.run_id);
                return Ok(());
            }
        }
        Err(error) if deterministic(&error) => {
            if batch.len() == 1 {
                if halt_fenced(pool, batch[0].0, "deterministic save validation failure").await? {
                    out.halted.push(batch[0].0.run_id);
                    out.commits += 1;
                } else {
                    out.stale.push(batch[0].0.run_id);
                }
                return Ok(());
            }
        }
        Err(error) => return Err(error),
    }
    let midpoint = batch.len() / 2;
    Box::pin(isolate(pool, &batch[..midpoint], out)).await?;
    Box::pin(isolate(pool, &batch[midpoint..], out)).await
}

pub(super) struct CommitFailure {
    pub error: sqlx::Error,
    pub revoked_saved: HashSet<Uuid>,
}

pub(super) async fn commit_into(
    pool: &PgPool,
    batch: &[(&Lease, &Save)],
    out: &mut GroupResult,
    partial_receipts: bool,
) -> Result<(), CommitFailure> {
    let Err(error) = isolate(pool, batch, out).await else {
        return Ok(());
    };
    let mut resolved: HashSet<_> = out
        .halted
        .iter()
        .chain(&out.stale)
        .chain(&out.refresh)
        .copied()
        .collect();
    if partial_receipts && !ambiguous(&error) {
        resolved.extend(&out.saved);
    }
    let leases: HashSet<_> = batch
        .iter()
        .filter(|(lease, _)| !resolved.contains(&lease.run_id))
        .map(|(lease, _)| authority(lease))
        .collect();
    let mut revoked_saved = HashSet::new();
    if partial_receipts && !out.saved.is_empty() {
        revoked_saved.extend(&out.saved);
        for (lease, _) in batch {
            if !leases.contains(&authority(lease)) {
                revoked_saved.remove(&lease.run_id);
            }
        }
    }
    Err(CommitFailure {
        error: revoke(pool, &leases, error).await,
        revoked_saved,
    })
}

pub async fn commit(pool: &PgPool, batch: &[(&Lease, &Save)]) -> Result<GroupResult, sqlx::Error> {
    if batch.is_empty() || batch.len() > 512 {
        return Err(sqlx::Error::Protocol("invalid group size".to_owned()));
    }
    let mut runs = HashSet::with_capacity(batch.len());
    if batch.iter().any(|(lease, _)| !runs.insert(lease.run_id)) {
        return Err(sqlx::Error::Protocol("duplicate run in group".to_owned()));
    }
    let mut out = GroupResult::default();
    commit_into(pool, batch, &mut out, false)
        .await
        .map_err(|failure| failure.error)?;
    Ok(out)
}
