use scarlett_core::fleet::{ModelTier, WorkItem, WorkState};
use sqlx::{Postgres, Row, Transaction};

use super::{
    ledger::work_item_from_row,
    model::{AdmissionQueuePosition, FleetError, parse_model_tier},
};

pub(super) async fn backlog(
    tx: &mut Transaction<'_, Postgres>,
    table: &str,
    now: i64,
    target_work_id: &str,
) -> Result<Vec<WorkItem>, FleetError> {
    let rows = sqlx::query(&format!(
        "WITH target AS (SELECT work_id,owner_id,repo_id,role,model_tier,resource_builds,resource_gpu_slots,resource_memory_bytes::text AS resource_memory_bytes,resource_disk_bytes::text AS resource_disk_bytes,first_seen_ms,work_state FROM {table} WHERE work_id=$2 AND expires_at_ms > $1), others AS (SELECT work_id,owner_id,repo_id,role,model_tier,resource_builds,resource_gpu_slots,resource_memory_bytes::text AS resource_memory_bytes,resource_disk_bytes::text AS resource_disk_bytes,first_seen_ms,work_state FROM {table} WHERE work_id<>$2 AND expires_at_ms > $1 ORDER BY first_seen_ms,role,repo_id,work_id LIMIT 255) SELECT * FROM target UNION ALL SELECT * FROM others ORDER BY first_seen_ms,role,repo_id,work_id"
    ))
    .bind(now)
    .bind(target_work_id)
    .fetch_all(&mut **tx)
    .await?;
    rows.iter()
        .map(|row| {
            let tier: ModelTier =
                parse_model_tier(row.try_get::<String, _>("model_tier")?.as_str())?;
            let state: String = row.try_get("work_state")?;
            let item = work_item_from_row(row, tier)?;
            Ok(if state == "ready" {
                item
            } else if state == "parked" {
                item.with_state(WorkState::Parked)
            } else {
                item.with_state(WorkState::Blocked)
            })
        })
        .collect()
}

pub(super) async fn position(
    tx: &mut Transaction<'_, Postgres>,
    table: &str,
    work_id: &str,
    now: i64,
) -> Result<AdmissionQueuePosition, FleetError> {
    let row = sqlx::query(&format!(
        "WITH target AS (SELECT work_id,first_seen_ms,last_seen_ms,role,repo_id FROM {table} WHERE work_id=$2) \
         SELECT target.first_seen_ms,target.last_seen_ms, \
                (SELECT COUNT(*) FROM {table} AS queued \
                 WHERE queued.expires_at_ms>$1 AND queued.work_id<>target.work_id \
                   AND target.first_seen_ms IS NOT NULL \
                   AND (queued.first_seen_ms,queued.role,queued.repo_id,queued.work_id) \
                       < (target.first_seen_ms,target.role,target.repo_id,target.work_id)) AS ahead \
         FROM target"
    ))
    .bind(now)
    .bind(work_id)
    .fetch_one(&mut **tx)
    .await?;
    let ahead: i64 = row.try_get("ahead")?;
    Ok(AdmissionQueuePosition {
        first_seen_ms: row.try_get("first_seen_ms")?,
        last_seen_ms: row.try_get("last_seen_ms")?,
        position: u64::try_from(ahead)
            .map_err(|_| FleetError::InvalidState)?
            .checked_add(1)
            .ok_or(FleetError::AccountingOverflow)?,
    })
}
