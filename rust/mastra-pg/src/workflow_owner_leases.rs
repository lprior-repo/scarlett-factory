use std::collections::HashMap;

use sqlx::{PgPool, Postgres, Row, Transaction};

const TABLE: &str = "public.mastra_workflow_run_owners";
const NOW_MS: &str = "(EXTRACT(EPOCH FROM clock_timestamp()) * 1000)::bigint";
const OWNER_COLUMNS: &str = "generation, \"ownerId\", \"leaseExpiresAt\", \"updatedAt\", (EXTRACT(EPOCH FROM clock_timestamp()) * 1000)::bigint AS \"nowMs\"";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunOwnershipRecord {
    pub run_id: String,
    pub generation: i64,
    pub owner_id: String,
    /// Unix epoch milliseconds; `None` means released.
    pub lease_expires_at: Option<i64>,
    /// Computed against PostgreSQL's clock in the same query as the record.
    pub live: bool,
    /// Unix epoch milliseconds, updated on claim, renewal, and release.
    pub updated_at: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaimRunOwnershipResult {
    pub acquired: bool,
    pub record: Option<RunOwnershipRecord>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenewRunOwnershipResult {
    pub renewed: bool,
    pub record: Option<RunOwnershipRecord>,
}

#[derive(Debug, thiserror::Error)]
#[error("PostgreSQL workflow ownership {operation} failed for run {run_id}: {source}")]
pub struct WorkflowOwnerLeaseError {
    operation: &'static str,
    run_id: String,
    #[source]
    source: sqlx::Error,
}

impl WorkflowOwnerLeaseError {
    fn new(operation: &'static str, run_id: &str, source: sqlx::Error) -> Self {
        Self {
            operation,
            run_id: run_id.to_owned(),
            source,
        }
    }
}

fn decode_record(
    run_id: String,
    row: &sqlx::postgres::PgRow,
) -> Result<RunOwnershipRecord, sqlx::Error> {
    let lease_expires_at: Option<i64> = row.try_get("leaseExpiresAt")?;
    let now_ms: i64 = row.try_get("nowMs")?;
    Ok(RunOwnershipRecord {
        run_id,
        generation: row.try_get("generation")?,
        owner_id: row.try_get("ownerId")?,
        lease_expires_at,
        live: lease_expires_at.is_some_and(|expires_at| expires_at > now_ms),
        updated_at: row.try_get("updatedAt")?,
    })
}

async fn read_in_transaction(
    tx: &mut Transaction<'_, Postgres>,
    run_id: &str,
) -> Result<Option<RunOwnershipRecord>, sqlx::Error> {
    let sql = format!("SELECT {OWNER_COLUMNS} FROM {TABLE} WHERE \"runId\" = $1");
    sqlx::query(&sql)
        .bind(run_id)
        .fetch_optional(&mut **tx)
        .await?
        .map(|row| decode_record(run_id.to_owned(), &row))
        .transpose()
}

/// Claims a run using the PostgreSQL clock and the row lock/generation fence used by Mastra.
pub async fn claim_run_ownership(
    pool: &PgPool,
    run_id: &str,
    owner_id: &str,
    lease_ms: i64,
    force: bool,
    expected_generation: Option<i64>,
) -> Result<ClaimRunOwnershipResult, WorkflowOwnerLeaseError> {
    let operation = "claim";
    let result = claim_inner(pool, run_id, owner_id, lease_ms, force, expected_generation).await;
    result.map_err(|error| WorkflowOwnerLeaseError::new(operation, run_id, error))
}

async fn claim_inner(
    pool: &PgPool,
    run_id: &str,
    owner_id: &str,
    lease_ms: i64,
    force: bool,
    expected_generation: Option<i64>,
) -> Result<ClaimRunOwnershipResult, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let lock_sql = format!("SELECT 1 FROM {TABLE} WHERE \"runId\" = $1 FOR UPDATE");
    let found = sqlx::query(&lock_sql)
        .bind(run_id)
        .fetch_optional(&mut *tx)
        .await?
        .is_some();
    if !found && expected_generation.is_some_and(|generation| generation != 0) {
        tx.commit().await?;
        return Ok(ClaimRunOwnershipResult {
            acquired: false,
            record: None,
        });
    }
    if !found {
        let insert_sql = format!(
            "INSERT INTO {TABLE} (\"runId\", generation, \"ownerId\", \"leaseExpiresAt\", \"updatedAt\") \
             VALUES ($1, GREATEST(1, {NOW_MS}), $2, {NOW_MS} + $3, {NOW_MS}) \
             ON CONFLICT (\"runId\") DO NOTHING RETURNING {OWNER_COLUMNS}"
        );
        let inserted = sqlx::query(&insert_sql)
            .bind(run_id)
            .bind(owner_id)
            .bind(lease_ms)
            .fetch_optional(&mut *tx)
            .await?;
        if let Some(row) = inserted {
            let record = decode_record(run_id.to_owned(), &row)?;
            tx.commit().await?;
            return Ok(ClaimRunOwnershipResult {
                acquired: true,
                record: Some(record),
            });
        }
    }
    let update_sql = format!(
        "UPDATE {TABLE} SET generation = generation + 1, \"ownerId\" = $2, \
         \"leaseExpiresAt\" = {NOW_MS} + $3, \"updatedAt\" = {NOW_MS} \
         WHERE \"runId\" = $1 AND ($4::bigint IS NULL OR generation = $4) \
         AND ($5::boolean OR \"leaseExpiresAt\" IS NULL OR \"leaseExpiresAt\" <= {NOW_MS}) \
         RETURNING {OWNER_COLUMNS}"
    );
    let claimed = sqlx::query(&update_sql)
        .bind(run_id)
        .bind(owner_id)
        .bind(lease_ms)
        .bind(expected_generation)
        .bind(force)
        .fetch_optional(&mut *tx)
        .await?;
    let result = if let Some(row) = claimed {
        ClaimRunOwnershipResult {
            acquired: true,
            record: Some(decode_record(run_id.to_owned(), &row)?),
        }
    } else {
        ClaimRunOwnershipResult {
            acquired: false,
            record: read_in_transaction(&mut tx, run_id).await?,
        }
    };
    tx.commit().await?;
    Ok(result)
}

/// Renews only the matching `(runId, generation, ownerId)` fence; expiration alone does not invalidate it.
pub async fn renew_run_ownership(
    pool: &PgPool,
    run_id: &str,
    generation: i64,
    owner_id: &str,
    lease_ms: i64,
) -> Result<RenewRunOwnershipResult, WorkflowOwnerLeaseError> {
    let sql = format!(
        "UPDATE {TABLE} SET \"leaseExpiresAt\" = {NOW_MS} + $4, \"updatedAt\" = {NOW_MS} \
         WHERE \"runId\" = $1 AND generation = $2 AND \"ownerId\" = $3 \
         AND \"leaseExpiresAt\" IS NOT NULL RETURNING {OWNER_COLUMNS}"
    );
    let result = async {
        let renewed = sqlx::query(&sql)
            .bind(run_id)
            .bind(generation)
            .bind(owner_id)
            .bind(lease_ms)
            .fetch_optional(pool)
            .await?;
        match renewed {
            Some(row) => Ok(RenewRunOwnershipResult {
                renewed: true,
                record: Some(decode_record(run_id.to_owned(), &row)?),
            }),
            None => Ok(RenewRunOwnershipResult {
                renewed: false,
                record: get_run_ownership(pool, run_id)
                    .await
                    .map_err(|error| error.source)?,
            }),
        }
    }
    .await;
    result.map_err(|error| WorkflowOwnerLeaseError::new("renew", run_id, error))
}

/// Releases only the exact matching generation and owner, retaining the ownership record.
pub async fn release_run_ownership(
    pool: &PgPool,
    run_id: &str,
    generation: i64,
    owner_id: &str,
) -> Result<bool, WorkflowOwnerLeaseError> {
    let sql = format!(
        "UPDATE {TABLE} SET \"leaseExpiresAt\" = NULL, \"updatedAt\" = {NOW_MS} \
         WHERE \"runId\" = $1 AND generation = $2 AND \"ownerId\" = $3 RETURNING \"runId\""
    );
    sqlx::query(&sql)
        .bind(run_id)
        .bind(generation)
        .bind(owner_id)
        .fetch_optional(pool)
        .await
        .map(|row| row.is_some())
        .map_err(|error| WorkflowOwnerLeaseError::new("release", run_id, error))
}

/// Reads an ownership record, evaluating lease liveness with PostgreSQL's clock.
pub async fn get_run_ownership(
    pool: &PgPool,
    run_id: &str,
) -> Result<Option<RunOwnershipRecord>, WorkflowOwnerLeaseError> {
    let sql = format!("SELECT {OWNER_COLUMNS} FROM {TABLE} WHERE \"runId\" = $1");
    sqlx::query(&sql)
        .bind(run_id)
        .fetch_optional(pool)
        .await
        .map_err(|error| WorkflowOwnerLeaseError::new("get", run_id, error))?
        .map(|row| decode_record(run_id.to_owned(), &row))
        .transpose()
        .map_err(|error| WorkflowOwnerLeaseError::new("get", run_id, error))
}

/// Reads all existing records for the requested run IDs in one PostgreSQL query.
pub async fn get_run_ownerships(
    pool: &PgPool,
    run_ids: &[String],
) -> Result<HashMap<String, RunOwnershipRecord>, WorkflowOwnerLeaseError> {
    if run_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let sql =
        format!("SELECT \"runId\", {OWNER_COLUMNS} FROM {TABLE} WHERE \"runId\" = ANY($1::text[])");
    let rows = sqlx::query(&sql)
        .bind(run_ids)
        .fetch_all(pool)
        .await
        .map_err(|source| WorkflowOwnerLeaseError::new("get many", "<multiple>", source))?;
    let row_count = rows.len();
    rows.into_iter()
        .try_fold(HashMap::with_capacity(row_count), |mut records, row| {
            let run_id: String = row
                .try_get("runId")
                .map_err(|source| WorkflowOwnerLeaseError::new("get many", "<multiple>", source))?;
            let record = decode_record(run_id.clone(), &row)
                .map_err(|source| WorkflowOwnerLeaseError::new("get many", "<multiple>", source))?;
            records.insert(run_id, record);
            Ok(records)
        })
}
