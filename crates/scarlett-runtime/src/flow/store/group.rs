use std::collections::BTreeSet;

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
    assert!(message.len() >= 1);
    assert!(message.len() <= 4096);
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
    assert!(lease.owner.len() >= 1);
    assert!(lease.owner.len() <= 1024);
    (lease.shard, lease.lease_no, &lease.owner)
}

fn revoke_arrays(leases: &BTreeSet<(i16, i64, &str)>) -> (Vec<i16>, Vec<i64>, Vec<String>) {
    assert!(leases.len() <= 512);
    let mut shards = Vec::with_capacity(leases.len());
    let mut lease_nos = Vec::with_capacity(leases.len());
    let mut owners = Vec::with_capacity(leases.len());
    for &(shard, lease_no, owner) in leases {
        shards.push(shard);
        lease_nos.push(lease_no);
        owners.push(owner.to_owned());
    }
    assert!(shards.len() == lease_nos.len());
    assert!(lease_nos.len() == owners.len());
    (shards, lease_nos, owners)
}

async fn revoke(
    pool: &PgPool,
    leases: &BTreeSet<(i16, i64, &str)>,
    error: sqlx::Error,
) -> sqlx::Error {
    assert!(leases.len() <= 512);
    let (shards, lease_nos, owners) = revoke_arrays(leases);
    assert!(shards.len() == leases.len());
    assert!(owners.len() == leases.len());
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
    assert!(reason.len() >= 1);
    assert!(reason.len() <= 4096);
    match halt_fenced(pool, lease, reason).await {
        Err(error) if ambiguous(&error) => {
            Err(revoke(pool, &BTreeSet::from([authority(lease)]), error).await)
        }
        result => result,
    }
}

async fn halt_fenced(pool: &PgPool, lease: &Lease, reason: &str) -> Result<bool, sqlx::Error> {
    assert!(reason.len() >= 1);
    assert!(reason.len() <= 4096);
    let mut tx = pool.begin().await?;
    let fence = ShardLease {
        shard: lease.shard,
        lease_no: lease.lease_no,
        owner: lease.owner.clone(),
    };
    assert!(fence.shard == lease.shard);
    assert!(fence.lease_no == lease.lease_no);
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

async fn locked_ids(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    lease: &Lease,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let locked = sqlx::query_scalar::<_, Uuid>(
        "SELECT r.run_id FROM flow.run c
         JOIN flow.run r ON r.run_id IN (c.run_id, c.parent_run) AND r.project_id = c.project_id
         WHERE c.run_id = $1 AND r.status = 'running'
         ORDER BY r.run_id FOR NO KEY UPDATE OF r",
    )
    .bind(lease.run_id)
    .fetch_all(&mut **tx)
    .await?;
    assert!(locked.len() <= 512);
    Ok(locked)
}

async fn mark_halted(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    lease: &Lease,
    result: &str,
) -> Result<bool, sqlx::Error> {
    assert!(result.len() >= 1);
    assert!(result.len() <= 1048576);
    let changed = sqlx::query(
        "UPDATE flow.run r SET status = 'halted', result = $1, finished_at = clock_timestamp()
         FROM flow.shard s
         WHERE r.run_id = $2 AND r.shard = $3 AND r.execution = $4 AND r.next_seq = $5
           AND r.engine_version = $6 AND r.graph_digest = $7 AND r.status = 'running'
           AND s.shard = r.shard AND r.engine_version = s.engine_version",
    )
    .bind(codec::pack(result)?)
    .bind(lease.run_id)
    .bind(lease.shard)
    .bind(lease.execution)
    .bind(lease.next_seq)
    .bind(lease.version)
    .bind(&lease.digest)
    .execute(&mut **tx)
    .await?
    .rows_affected()
        == 1;
    Ok(changed)
}

async fn write_halt_effect(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    lease: &Lease,
    result: String,
) -> Result<(), sqlx::Error> {
    assert!(result.len() >= 1);
    assert!(result.len() <= 1048576);
    super::effects::write(
        tx,
        lease,
        &Save {
            finish: Some(("halted".to_owned(), result)),
            ..Save::default()
        },
    )
    .await
}

async fn wake_parent_if_any(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    locked: Vec<Uuid>,
    lease: &Lease,
) -> Result<(), sqlx::Error> {
    assert!(locked.len() <= 512);
    if let Some(parent) = locked.into_iter().find(|id| *id != lease.run_id) {
        super::inbox::wake_parent(tx, parent, lease.run_id, "halted").await?;
    }
    Ok(())
}

pub(super) async fn halt_locked(
    mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
    lease: &Lease,
    fence: ShardLease,
    result: String,
) -> Result<bool, sqlx::Error> {
    assert!(fence.shard == lease.shard);
    assert!(fence.lease_no == lease.lease_no);
    assert!(result.len() >= 1);
    assert!(result.len() <= 1048576);
    let locked = locked_ids(&mut tx, lease).await?;
    assert!(locked.len() <= 512);
    if !mark_halted(&mut tx, lease, &result).await? {
        tx.rollback().await?;
        return Ok(false);
    }
    if !super::budget::reserve_batch(&mut tx, &[lease.run_id], &[0], &[lease.run_id]).await? {
        tx.rollback().await?;
        return Err(sqlx::Error::Protocol("budget_conflict".to_owned()));
    }
    write_halt_effect(&mut tx, lease, result).await?;
    wake_parent_if_any(&mut tx, locked, lease).await?;
    if !shard::fence(&mut tx, &fence).await? {
        tx.rollback().await?;
        return Ok(false);
    }
    tx.commit().await?;
    Ok(true)
}

fn push_saved(out: &mut GroupResult, batch: &[(&Lease, &Save)]) {
    assert!(batch.len() >= 1);
    assert!(batch.len() <= 512);
    assert!(out.commits < u64::MAX);
    out.saved
        .extend(batch.iter().map(|(lease, _)| lease.run_id));
    out.commits += 1;
    assert!(out.saved.len() >= 1);
    assert!(out.commits >= 1);
}

fn push_stale(out: &mut GroupResult, batch: &[(&Lease, &Save)]) {
    assert!(batch.len() == 1);
    assert!(batch.len() >= 1);
    assert!(batch.len() <= 512);
    let first = batch.first();
    assert!(first.is_some());
    if let Some((lease, _)) = first {
        out.stale.push(lease.run_id);
    }
    assert!(out.stale.len() >= 1);
    assert!(out.stale.len() <= 512);
}

fn push_refresh(out: &mut GroupResult, batch: &[(&Lease, &Save)]) {
    assert!(batch.len() == 1);
    assert!(batch.len() >= 1);
    assert!(batch.len() <= 512);
    let first = batch.first();
    assert!(first.is_some());
    if let Some((lease, _)) = first {
        out.refresh.push(lease.run_id);
    }
    assert!(out.refresh.len() >= 1);
    assert!(out.refresh.len() <= 512);
}

async fn isolate_single(
    pool: &PgPool,
    batch: &[(&Lease, &Save)],
    out: &mut GroupResult,
) -> Result<(), sqlx::Error> {
    assert!(batch.len() == 1);
    assert!(batch.len() >= 1);
    assert!(batch.len() <= 512);
    let first = batch.first();
    assert!(first.is_some());
    let Some((lease, _)) = first else {
        return Ok(());
    };
    if halt_fenced(pool, lease, "deterministic save validation failure").await? {
        out.halted.push(lease.run_id);
        assert!(out.commits < u64::MAX);
        out.commits += 1;
        assert!(out.halted.len() >= 1);
        assert!(out.commits >= 1);
    } else {
        out.stale.push(lease.run_id);
        assert!(out.stale.len() >= 1);
        assert!(out.stale.len() <= 512);
    }
    Ok(())
}

async fn isolate(
    pool: &PgPool,
    batch: &[(&Lease, &Save)],
    out: &mut GroupResult,
) -> Result<(), sqlx::Error> {
    assert!(batch.len() >= 1);
    assert!(batch.len() <= 512);
    let mut stack: Vec<&[(&Lease, &Save)]> = Vec::with_capacity(64);
    stack.push(batch);
    assert!(stack.len() >= 1);
    assert!(stack.len() <= 64);
    while let Some(current) = stack.pop() {
        assert!(current.len() >= 1);
        assert!(current.len() <= 512);
        assert!(stack.len() <= 64);
        match turn::save_batch(pool, current).await {
            Ok(true) => {
                push_saved(out, current);
            }
            Ok(false) => {
                if current.len() == 1 {
                    push_stale(out, current);
                } else {
                    let midpoint = current.len() / 2;
                    assert!(midpoint >= 1);
                    assert!(midpoint < current.len());
                    stack.push(&current[midpoint..]);
                    stack.push(&current[..midpoint]);
                }
            }
            Err(error) if refresh_error(&error) => {
                if current.len() == 1 {
                    push_refresh(out, current);
                } else {
                    let midpoint = current.len() / 2;
                    assert!(midpoint >= 1);
                    assert!(midpoint < current.len());
                    stack.push(&current[midpoint..]);
                    stack.push(&current[..midpoint]);
                }
            }
            Err(error) if deterministic(&error) => {
                if current.len() == 1 {
                    isolate_single(pool, current, out).await?;
                } else {
                    let midpoint = current.len() / 2;
                    assert!(midpoint >= 1);
                    assert!(midpoint < current.len());
                    stack.push(&current[midpoint..]);
                    stack.push(&current[..midpoint]);
                }
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

pub(super) struct CommitFailure {
    pub error: sqlx::Error,
    pub revoked_saved: BTreeSet<Uuid>,
}

fn resolved_set(out: &GroupResult) -> BTreeSet<Uuid> {
    assert!(out.halted.len() <= 512);
    assert!(out.stale.len() <= 512);
    assert!(out.refresh.len() <= 512);
    let resolved: BTreeSet<Uuid> = out
        .halted
        .iter()
        .chain(&out.stale)
        .chain(&out.refresh)
        .copied()
        .collect();
    assert!(resolved.len() <= 512);
    resolved
}

fn unresolved_leases<'a>(
    batch: &[(&'a Lease, &Save)],
    resolved: &BTreeSet<Uuid>,
) -> BTreeSet<(i16, i64, &'a str)> {
    assert!(batch.len() >= 1);
    assert!(batch.len() <= 512);
    assert!(resolved.len() <= 512);
    batch
        .iter()
        .filter(|(lease, _)| !resolved.contains(&lease.run_id))
        .map(|(lease, _)| authority(lease))
        .collect()
}

fn revoked_saved_set(
    batch: &[(&Lease, &Save)],
    out: &GroupResult,
    leases: &BTreeSet<(i16, i64, &str)>,
    partial_receipts: bool,
) -> BTreeSet<Uuid> {
    assert!(batch.len() >= 1);
    assert!(batch.len() <= 512);
    assert!(leases.len() <= 512);
    let mut revoked_saved = BTreeSet::new();
    if partial_receipts && !out.saved.is_empty() {
        revoked_saved.extend(&out.saved);
        for (lease, _) in batch {
            if !leases.contains(&authority(lease)) {
                revoked_saved.remove(&lease.run_id);
            }
        }
    }
    assert!(revoked_saved.len() <= 512);
    revoked_saved
}

pub(super) async fn commit_into(
    pool: &PgPool,
    batch: &[(&Lease, &Save)],
    out: &mut GroupResult,
    partial_receipts: bool,
) -> Result<(), CommitFailure> {
    assert!(batch.len() >= 1);
    assert!(batch.len() <= 512);
    let Err(error) = isolate(pool, batch, out).await else {
        return Ok(());
    };
    let mut resolved = resolved_set(out);
    assert!(resolved.len() <= 512);
    if partial_receipts && !ambiguous(&error) {
        resolved.extend(&out.saved);
    }
    assert!(resolved.len() <= 512);
    let leases = unresolved_leases(batch, &resolved);
    assert!(leases.len() <= 512);
    Err(CommitFailure {
        error: revoke(pool, &leases, error).await,
        revoked_saved: revoked_saved_set(batch, out, &leases, partial_receipts),
    })
}

pub async fn commit(pool: &PgPool, batch: &[(&Lease, &Save)]) -> Result<GroupResult, sqlx::Error> {
    if batch.is_empty() || batch.len() > 512 {
        return Err(sqlx::Error::Protocol("invalid group size".to_owned()));
    }
    assert!(batch.len() >= 1);
    assert!(batch.len() <= 512);
    let mut runs = BTreeSet::new();
    assert!(runs.is_empty());
    assert!(runs.len() == 0);
    if batch.iter().any(|(lease, _)| !runs.insert(lease.run_id)) {
        return Err(sqlx::Error::Protocol("duplicate run in group".to_owned()));
    }
    assert!(runs.len() == batch.len());
    assert!(runs.len() >= 1);
    let mut out = GroupResult::default();
    commit_into(pool, batch, &mut out, false)
        .await
        .map_err(|failure| failure.error)?;
    Ok(out)
}
