use serde_json::Value;
use sqlx::{PgPool, Row};

use crate::pg::workflow_run_checkpoints::{RunWriteFence, lock_workflow_run_checkpoint};

include!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../verification/verus/workflow/append.rs"
));

const EVENTS: &str = "public.scarlett_workflow_engine_events";
const MAX_RECORD_BYTES: usize = 1024 * 1024;
pub const MAX_RECORDS: usize = 2048;
pub const MAX_AGGREGATE_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunKey<'a> {
    pub workflow: &'a str,
    pub run: &'a str,
    pub digest: &'a str,
}

pub async fn append(
    pool: &PgPool,
    key: RunKey<'_>,
    fence: RunWriteFence<'_>,
    seq: i32,
    record: &Value,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    append_tx(&mut tx, key, fence, seq, record).await?;
    tx.commit().await
}

pub async fn append_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    key: RunKey<'_>,
    fence: RunWriteFence<'_>,
    seq: i32,
    record: &Value,
) -> Result<(), sqlx::Error> {
    let bytes = serde_json::to_vec(record).map_err(|error| {
        sqlx::Error::Protocol(format!("workflow journal encoding failed: {error}"))
    })?;
    if bytes.is_empty() || bytes.len() > MAX_RECORD_BYTES {
        return Err(protocol("workflow journal record exceeds 1 MiB"));
    }
    if seq < 1 {
        return Err(protocol("workflow journal sequence must start at 1"));
    }
    if key.workflow.is_empty() || key.run.is_empty() || key.digest.is_empty() {
        return Err(protocol("workflow journal key fields must be non-empty"));
    }
    lock_workflow_run_checkpoint(&mut *tx, key.workflow, key.run, Some(fence))
        .await
        .map_err(|error| protocol(format!("workflow journal lease fence rejected: {error}")))?;
    let lease_valid: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM public.scarlett_workflow_run_owners WHERE \"runId\" = $1 AND generation = $2 AND \"ownerId\" = $3 AND \"leaseExpiresAt\" > (EXTRACT(EPOCH FROM clock_timestamp()) * 1000)::bigint)",
    )
    .bind(fence.run_id)
    .bind(fence.generation)
    .bind(fence.owner_id)
    .fetch_one(&mut **tx)
    .await?;
    if !lease_valid {
        return Err(protocol(
            "workflow journal lease fence rejected: lease expired or released",
        ));
    }
    let status: Option<String> = sqlx::query_scalar(
        "SELECT status FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(key.workflow)
    .bind(key.run)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(status) = status else {
        return Err(sqlx::Error::RowNotFound);
    };

    let current: Option<(i32, String, i64)> = sqlx::query_as(&format!(
        "SELECT seq, digest, total_bytes FROM {EVENTS} WHERE workflow_name = $1 AND run_id = $2 ORDER BY seq DESC LIMIT 1"
    ))
    .bind(key.workflow)
    .bind(key.run)
    .fetch_optional(&mut **tx)
    .await?;
    let total_bytes = if let Some((last, last_digest, last_total_bytes)) = current {
        if last_digest != key.digest {
            return Err(protocol("workflow journal digest mismatch"));
        }
        if seq <= last {
            let existing: Option<(String, Value)> = sqlx::query_as(&format!(
                "SELECT digest, record FROM {EVENTS} WHERE workflow_name = $1 AND run_id = $2 AND seq = $3"
            ))
            .bind(key.workflow)
            .bind(key.run)
            .bind(seq)
            .fetch_optional(&mut **tx)
            .await?;
            let Some((digest, stored)) = existing else {
                return Err(protocol("workflow journal sequence is ambiguous"));
            };
            if digest == key.digest && stored == *record {
                return Ok(());
            }
            return Err(protocol(
                "workflow journal duplicate conflicts with stored record",
            ));
        }
        if !workflow_next_sequence!(last, seq, i32::try_from(MAX_RECORDS).unwrap_or(i32::MAX)) {
            return Err(protocol("workflow journal sequence gap"));
        }
        let used = usize::try_from(last_total_bytes)
            .map_err(|_| protocol("workflow journal aggregate limit exceeded"))?;
        if !super::history_budget::fits_history(used, bytes.len(), MAX_AGGREGATE_BYTES) {
            return Err(protocol("workflow journal aggregate limit exceeded"));
        }
        used.checked_add(bytes.len())
            .ok_or_else(|| protocol("workflow journal aggregate limit exceeded"))?
    } else {
        if !workflow_next_sequence!(0, seq, i32::try_from(MAX_RECORDS).unwrap_or(i32::MAX)) {
            return Err(protocol("workflow journal sequence must start at 1"));
        }
        if !super::history_budget::fits_history(0, bytes.len(), MAX_AGGREGATE_BYTES) {
            return Err(protocol("workflow journal aggregate limit exceeded"));
        }
        bytes.len()
    };
    if total_bytes > MAX_AGGREGATE_BYTES {
        return Err(protocol("workflow journal aggregate limit exceeded"));
    }
    if status != "running" {
        return Err(protocol(
            "workflow journal append requires a running workflow",
        ));
    }
    if seq > i32::try_from(MAX_RECORDS).unwrap_or(i32::MAX) {
        return Err(protocol("workflow journal record limit exceeded"));
    }

    sqlx::query(&format!(
        "INSERT INTO {EVENTS} (workflow_name, run_id, seq, digest, record, total_bytes) VALUES ($1, $2, $3, $4, $5, $6)"
    ))
    .bind(key.workflow)
    .bind(key.run)
    .bind(seq)
    .bind(key.digest)
    .bind(record)
    .bind(i64::try_from(total_bytes).map_err(|_| protocol("workflow journal aggregate limit exceeded"))?)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn read(pool: &PgPool, key: RunKey<'_>) -> Result<Vec<Value>, sqlx::Error> {
    if key.workflow.is_empty() || key.run.is_empty() || key.digest.is_empty() {
        return Err(protocol("workflow journal key fields must be non-empty"));
    }
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    sqlx::query("SET LOCAL statement_timeout = '5s'")
        .execute(&mut *tx)
        .await?;
    let summary: (i32, i64) = sqlx::query_as(&format!(
        "SELECT COALESCE(max(seq), 0), COALESCE(max(total_bytes), 0) FROM {EVENTS} WHERE workflow_name = $1 AND run_id = $2"
    ))
    .bind(key.workflow)
    .bind(key.run)
    .fetch_one(&mut *tx)
    .await?;
    if summary.0 > i32::try_from(MAX_RECORDS).unwrap_or(i32::MAX)
        || summary.1 < 0
        || usize::try_from(summary.1).unwrap_or(usize::MAX) > MAX_AGGREGATE_BYTES
    {
        return Err(protocol("workflow journal read budget exceeded"));
    }
    let rows = sqlx::query(&format!(
        "SELECT seq, digest, record FROM {EVENTS} WHERE workflow_name = $1 AND run_id = $2 ORDER BY seq ASC LIMIT $3"
    ))
    .bind(key.workflow)
    .bind(key.run)
    .bind(i64::try_from(MAX_RECORDS + 1).unwrap_or(i64::MAX))
    .fetch_all(&mut *tx)
    .await?;
    if rows.len() > MAX_RECORDS {
        return Err(protocol("workflow journal record limit exceeded"));
    }
    let mut records = Vec::with_capacity(rows.len());
    let mut bytes = 0usize;
    for (index, row) in rows.into_iter().enumerate() {
        let seq: i32 = row.try_get("seq")?;
        if seq != i32::try_from(index + 1).unwrap_or(i32::MAX) {
            return Err(protocol("workflow journal sequence is not contiguous"));
        }
        let digest: String = row.try_get("digest")?;
        if digest != key.digest {
            return Err(protocol("workflow journal digest mismatch"));
        }
        let record: Value = row.try_get("record")?;
        let size = serde_json::to_vec(&record)
            .map_err(|error| {
                sqlx::Error::Protocol(format!("workflow journal decoding failed: {error}"))
            })?
            .len();
        if size > MAX_RECORD_BYTES || bytes > MAX_AGGREGATE_BYTES.saturating_sub(size) {
            return Err(protocol("workflow journal read budget exceeded"));
        }
        bytes += size;
        records.push(record);
    }
    tx.commit().await?;
    Ok(records)
}

pub(crate) async fn cancel_locked(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    key: RunKey<'_>,
) -> Result<(), sqlx::Error> {
    if key.workflow.is_empty() || key.run.is_empty() || key.digest.is_empty() {
        return Err(protocol("workflow journal key fields must be non-empty"));
    }
    let record = serde_json::json!({"type": "canceled"});
    let size = serde_json::to_vec(&record)
        .map_err(|error| {
            sqlx::Error::Protocol(format!("workflow journal encoding failed: {error}"))
        })?
        .len();
    let inserted = sqlx::query(&format!(
        "WITH last AS (SELECT e.seq, e.digest, e.total_bytes, r.status FROM {EVENTS} e JOIN public.scarlett_workflow_runs r USING (workflow_name, run_id) WHERE e.workflow_name = $1 AND e.run_id = $2 ORDER BY e.seq DESC LIMIT 1) INSERT INTO {EVENTS} (workflow_name, run_id, seq, digest, record, total_bytes) SELECT $1, $2, last.seq + 1, $3, $4, last.total_bytes + $5 FROM last WHERE last.digest = $3 AND last.status = 'running' AND last.seq >= 1 AND last.seq < $6 AND last.total_bytes >= 0 AND last.total_bytes <= $7 - $5 RETURNING seq"
    ))
    .bind(key.workflow)
    .bind(key.run)
    .bind(key.digest)
    .bind(&record)
    .bind(i64::try_from(size).map_err(|_| protocol("workflow journal aggregate limit exceeded"))?)
    .bind(i32::try_from(MAX_RECORDS).unwrap_or(i32::MAX))
    .bind(i64::try_from(MAX_AGGREGATE_BYTES).unwrap_or(i64::MAX))
    .fetch_optional(&mut **tx)
    .await?;
    if inserted.is_none() {
        return Err(protocol("workflow journal cancellation rejected"));
    }
    Ok(())
}

fn protocol(message: impl Into<String>) -> sqlx::Error {
    sqlx::Error::Protocol(message.into())
}
