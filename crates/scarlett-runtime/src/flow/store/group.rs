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

async fn expire_uncertain(pool: &PgPool, batch: &[(&Lease, &Save)]) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    let shards: Vec<i16> = batch.iter().map(|(lease, _)| lease.shard).collect();
    let lease_nos: Vec<i64> = batch.iter().map(|(lease, _)| lease.lease_no).collect();
    let owners: Vec<String> = batch.iter().map(|(lease, _)| lease.owner.clone()).collect();
    sqlx::query(
        "UPDATE flow.shard AS s SET lease_until = clock_timestamp() - interval '1 second'
         FROM UNNEST($1::smallint[], $2::bigint[], $3::text[]) AS v(shard, lease_no, lease_owner)
         WHERE s.shard = v.shard AND s.lease_no = v.lease_no AND s.lease_owner = v.lease_owner",
    )
    .bind(&shards)
    .bind(&lease_nos)
    .bind(&owners)
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

async fn halt(pool: &PgPool, lease: &Lease, error: &str) -> Result<bool, sqlx::Error> {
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
    let result = serde_json::json!({"error": error}).to_string();
    let packed = codec::pack(&result)?;
    super::effects::write(
        &mut tx,
        lease,
        &Save {
            finish: Some(("halted".to_owned(), result)),
            ..Save::default()
        },
    )
    .await?;
    let changed = sqlx::query(
        "UPDATE flow.run SET status = 'halted', result = $1, finished_at = clock_timestamp()
         WHERE run_id = $2 AND shard = $3 AND execution = $4 AND next_seq = $5
           AND engine_version = $6 AND graph_digest = $7 AND status = 'running'",
    )
    .bind(packed)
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
    tx.commit().await?;
    Ok(true)
}

async fn current_lease(pool: &PgPool, lease: &Lease) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (
            SELECT 1 FROM flow.run r JOIN flow.shard s ON s.shard = r.shard
            WHERE r.run_id = $1 AND r.shard = $2 AND r.execution = $3
              AND r.next_seq = $4 AND r.engine_version = $5 AND r.graph_digest = $6
              AND r.status = 'running' AND s.lease_no = $7 AND s.lease_owner = $8
              AND s.lease_until > clock_timestamp()
        )",
    )
    .bind(lease.run_id)
    .bind(lease.shard)
    .bind(lease.execution)
    .bind(lease.next_seq)
    .bind(lease.version)
    .bind(&lease.digest)
    .bind(lease.lease_no)
    .bind(&lease.owner)
    .fetch_one(pool)
    .await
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
                if !current_lease(pool, batch[0].0).await? {
                    out.stale.push(batch[0].0.run_id);
                    return Ok(());
                }
                if halt(pool, batch[0].0, "deterministic save validation failure").await? {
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

pub(super) async fn commit_into(
    pool: &PgPool,
    batch: &[(&Lease, &Save)],
    out: &mut GroupResult,
) -> Result<(), sqlx::Error> {
    if batch.is_empty() || batch.len() > 512 {
        return Err(sqlx::Error::Protocol("invalid group size".to_owned()));
    }
    let mut runs = std::collections::HashSet::with_capacity(batch.len());
    if batch.iter().any(|(lease, _)| !runs.insert(lease.run_id)) {
        return Err(sqlx::Error::Protocol("duplicate run in group".to_owned()));
    }
    if let Err(error) = isolate(pool, batch, out).await {
        let resolved: std::collections::HashSet<Uuid> = out
            .saved
            .iter()
            .chain(out.halted.iter())
            .chain(out.stale.iter())
            .chain(out.refresh.iter())
            .copied()
            .collect();
        let affected_shards: std::collections::HashSet<i16> = batch
            .iter()
            .filter(|(lease, _)| !resolved.contains(&lease.run_id))
            .map(|(lease, _)| lease.shard)
            .collect();
        let affected: Vec<(&Lease, &Save)> = batch
            .iter()
            .copied()
            .filter(|(lease, _)| affected_shards.contains(&lease.shard))
            .collect();
        if let Err(expire_error) = expire_uncertain(pool, &affected).await {
            let _ = expire_error;
        }
        return Err(error);
    }
    Ok(())
}

pub async fn commit(pool: &PgPool, batch: &[(&Lease, &Save)]) -> Result<GroupResult, sqlx::Error> {
    let mut out = GroupResult::default();
    commit_into(pool, batch, &mut out).await?;
    Ok(out)
}
