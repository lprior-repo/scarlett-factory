use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use sqlx::postgres::PgExecutor;
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use crate::units::contract::ProjectScope;

pub(super) const BLOB_MAX: usize = 4_718_592;

#[derive(Clone, Debug)]
pub(super) struct RecordLeaseStore {
    pool: PgPool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OpenAccess<'a> {
    Create(&'a str),
    Write(&'a str),
    Read,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct LogRecord {
    pub seq: u64,
    pub recorded_at: u64,
    pub record: Value,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PlatformRecord {
    pub seq: u64,
    pub recorded_at: u64,
    pub record: Value,
    pub execution: Option<u64>,
    pub firing: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum StoreError {
    NotFound,
    Exists,
    Leased(String),
    StaleOwner,
    Conflict { log: String, seq: u64 },
    InvalidNumber(&'static str),
    InvalidStored(&'static str),
    BlobTooLarge,
    BlobNotFound,
    BlobIntegrity,
    Database,
}

impl RecordLeaseStore {
    pub(super) fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub(super) async fn open(
        &self,
        scope: &ProjectScope,
        run_id: Uuid,
        access: OpenAccess<'_>,
        now_ms: i64,
    ) -> Result<String, StoreError> {
        let mut transaction = self.pool.begin().await.map_err(|_| StoreError::Database)?;
        let locator = match access {
            OpenAccess::Create(owner) => {
                let base = lock_base_run(&mut transaction, scope, run_id).await?;
                if !base {
                    return Err(StoreError::NotFound);
                }
                let inserted = sqlx::query(
                    "INSERT INTO public.scarlett_run_record_leases
                         (org, project_id, run_id, owner, fencing, acquired_at_ms, created_at_ms)
                     VALUES ($1, $2, $3, $4, 1, $5, $5)
                     ON CONFLICT (org, project_id, run_id) DO NOTHING",
                )
                .bind(scope.org_id())
                .bind(scope.project_id().to_string())
                .bind(run_id)
                .bind(owner)
                .bind(now_ms)
                .execute(&mut *transaction)
                .await
                .map_err(|_| StoreError::Database)?;
                if inserted.rows_affected() == 0 {
                    return Err(StoreError::Exists);
                }
                locator(run_id)
            }
            OpenAccess::Write(owner) => {
                let lease = lock_lease(&mut transaction, scope, run_id).await?;
                let Some(lease) = lease else {
                    return Err(StoreError::NotFound);
                };
                let current_owner: Option<String> =
                    lease.try_get("owner").map_err(|_| StoreError::Database)?;
                match current_owner.as_deref() {
                    Some(current) => {
                        if current != owner {
                            return Err(StoreError::Leased(current.to_owned()));
                        }
                    }
                    None => {
                        let fencing: i64 =
                            lease.try_get("fencing").map_err(|_| StoreError::Database)?;
                        let next = fencing
                            .checked_add(1)
                            .ok_or(StoreError::InvalidNumber("fencing"))?;
                        sqlx::query(
                            "UPDATE public.scarlett_run_record_leases
                             SET owner = $4, fencing = $5, acquired_at_ms = $6
                             WHERE org = $1 AND project_id = $2 AND run_id = $3",
                        )
                        .bind(scope.org_id())
                        .bind(scope.project_id().to_string())
                        .bind(run_id)
                        .bind(owner)
                        .bind(next)
                        .bind(now_ms)
                        .execute(&mut *transaction)
                        .await
                        .map_err(|_| StoreError::Database)?;
                    }
                }
                locator(run_id)
            }
            OpenAccess::Read => {
                require_lease(&mut *transaction, scope, run_id).await?;
                locator(run_id)
            }
        };
        transaction
            .commit()
            .await
            .map_err(|_| StoreError::Database)?;
        Ok(locator)
    }

    pub(super) async fn release(
        &self,
        scope: &ProjectScope,
        run_id: Uuid,
        owner: &str,
    ) -> Result<(), StoreError> {
        let mut transaction = self.pool.begin().await.map_err(|_| StoreError::Database)?;
        if lock_lease(&mut transaction, scope, run_id).await?.is_none() {
            return Err(StoreError::NotFound);
        }
        end_lease(&mut transaction, scope, run_id, owner).await?;
        transaction.commit().await.map_err(|_| StoreError::Database)
    }

    pub(super) async fn list_records(
        &self,
        scope: &ProjectScope,
        run_id: Uuid,
        log: &str,
    ) -> Result<Vec<LogRecord>, StoreError> {
        require_lease(&self.pool, scope, run_id).await?;
        let rows = sqlx::query(
            "SELECT seq, recorded_at, record FROM public.scarlett_run_log_records
             WHERE org = $1 AND project_id = $2 AND run_id = $3 AND log = $4 ORDER BY seq",
        )
        .bind(scope.org_id())
        .bind(scope.project_id().to_string())
        .bind(run_id)
        .bind(log)
        .fetch_all(&self.pool)
        .await
        .map_err(|_| StoreError::Database)?;
        rows.iter().map(decode_log_record).collect()
    }

    pub(super) async fn append_records(
        &self,
        scope: &ProjectScope,
        run_id: Uuid,
        owner: &str,
        log: &str,
        records: &[LogRecord],
    ) -> Result<(), StoreError> {
        let mut transaction = self.pool.begin().await.map_err(|_| StoreError::Database)?;
        let lease = lock_lease(&mut transaction, scope, run_id).await?;
        let Some(lease) = lease else {
            return Err(StoreError::NotFound);
        };
        let fencing = check_owner(&lease, owner)?;
        let head: i64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(seq) + 1, 0) FROM public.scarlett_run_log_records
             WHERE org = $1 AND project_id = $2 AND run_id = $3 AND log = $4",
        )
        .bind(scope.org_id())
        .bind(scope.project_id().to_string())
        .bind(run_id)
        .bind(log)
        .fetch_one(&mut *transaction)
        .await
        .map_err(|_| StoreError::Database)?;
        let mut next = u64::try_from(head).map_err(|_| StoreError::InvalidStored("log head"))?;
        for record in records {
            if record.seq < next {
                let stored = sqlx::query(
                    "SELECT seq, recorded_at, record FROM public.scarlett_run_log_records
                     WHERE org = $1 AND project_id = $2 AND run_id = $3 AND log = $4 AND seq = $5",
                )
                .bind(scope.org_id())
                .bind(scope.project_id().to_string())
                .bind(run_id)
                .bind(log)
                .bind(column(record.seq)?)
                .fetch_optional(&mut *transaction)
                .await
                .map_err(|_| StoreError::Database)?;
                let same = match stored {
                    Some(row) => decode_log_record(&row)? == *record,
                    None => false,
                };
                if same {
                    continue;
                }
                return Err(StoreError::Conflict {
                    log: log.to_owned(),
                    seq: record.seq,
                });
            }
            if record.seq != next {
                return Err(StoreError::Conflict {
                    log: log.to_owned(),
                    seq: record.seq,
                });
            }
            sqlx::query(
                "INSERT INTO public.scarlett_run_log_records
                     (org, project_id, run_id, log, seq, recorded_at, record, fencing)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
            )
            .bind(scope.org_id())
            .bind(scope.project_id().to_string())
            .bind(run_id)
            .bind(log)
            .bind(column(record.seq)?)
            .bind(column(record.recorded_at)?)
            .bind(&record.record)
            .bind(fencing)
            .execute(&mut *transaction)
            .await
            .map_err(|_| StoreError::Database)?;
            next = next
                .checked_add(1)
                .ok_or(StoreError::InvalidNumber("seq"))?;
        }
        transaction.commit().await.map_err(|_| StoreError::Database)
    }

    pub(super) async fn list_platform_records(
        &self,
        scope: &ProjectScope,
        run_id: Uuid,
        kind: Option<&str>,
    ) -> Result<Vec<PlatformRecord>, StoreError> {
        require_base_run(&self.pool, scope, run_id).await?;
        let rows = sqlx::query(
            "SELECT seq, recorded_at, record, execution, firing FROM public.scarlett_run_platform_records
             WHERE org = $1 AND project_id = $2 AND run_id = $3
               AND ($4::text IS NULL OR kind = $4)
             ORDER BY seq",
        )
        .bind(scope.org_id())
        .bind(scope.project_id().to_string())
        .bind(run_id)
        .bind(kind)
        .fetch_all(&self.pool)
        .await
        .map_err(|_| StoreError::Database)?;
        rows.iter().map(decode_platform_record).collect()
    }

    pub(super) async fn append_platform_record(
        &self,
        scope: &ProjectScope,
        run_id: Uuid,
        record: &Value,
        kind: &str,
        execution: Option<u64>,
        firing: Option<u64>,
        now_ms: i64,
    ) -> Result<PlatformRecord, StoreError> {
        let mut transaction = self.pool.begin().await.map_err(|_| StoreError::Database)?;
        if !lock_base_run(&mut transaction, scope, run_id).await? {
            return Err(StoreError::NotFound);
        }
        let execution = execution.map(column).transpose()?;
        let firing = firing.map(column).transpose()?;
        let row = sqlx::query(
            "INSERT INTO public.scarlett_run_platform_records
                 (org, project_id, run_id, seq, recorded_at, kind, record, execution, firing)
             SELECT $1, $2, $3, COALESCE(MAX(seq), 0) + 1, $4, $5, $6, $7, $8
             FROM public.scarlett_run_platform_records
             WHERE org = $1 AND project_id = $2 AND run_id = $3
             RETURNING seq, recorded_at, record, execution, firing",
        )
        .bind(scope.org_id())
        .bind(scope.project_id().to_string())
        .bind(run_id)
        .bind(now_ms)
        .bind(kind)
        .bind(record)
        .bind(execution)
        .bind(firing)
        .fetch_one(&mut *transaction)
        .await
        .map_err(|_| StoreError::Database)?;
        let stored = decode_platform_record(&row)?;
        transaction
            .commit()
            .await
            .map_err(|_| StoreError::Database)?;
        Ok(stored)
    }

    pub(super) async fn write_blob(
        &self,
        scope: &ProjectScope,
        run_id: Uuid,
        owner: &str,
        bytes: &[u8],
        now_ms: i64,
    ) -> Result<String, StoreError> {
        if bytes.len() > BLOB_MAX {
            return Err(StoreError::BlobTooLarge);
        }
        let hash = digest_hex(bytes);
        let mut transaction = self.pool.begin().await.map_err(|_| StoreError::Database)?;
        let lease = lock_lease(&mut transaction, scope, run_id).await?;
        let Some(lease) = lease else {
            return Err(StoreError::NotFound);
        };
        check_owner(&lease, owner)?;
        sqlx::query(
            "INSERT INTO public.scarlett_run_record_blobs
                 (org, project_id, run_id, hash, data, created_at_ms)
             VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (org, project_id, run_id, hash) DO NOTHING",
        )
        .bind(scope.org_id())
        .bind(scope.project_id().to_string())
        .bind(run_id)
        .bind(&hash)
        .bind(bytes)
        .bind(now_ms)
        .execute(&mut *transaction)
        .await
        .map_err(|_| StoreError::Database)?;
        transaction
            .commit()
            .await
            .map_err(|_| StoreError::Database)?;
        Ok(hash)
    }

    pub(super) async fn read_blob(
        &self,
        scope: &ProjectScope,
        run_id: Uuid,
        hash: &str,
    ) -> Result<Vec<u8>, StoreError> {
        require_lease(&self.pool, scope, run_id).await?;
        let bytes: Vec<u8> = sqlx::query_scalar(
            "SELECT data FROM public.scarlett_run_record_blobs
             WHERE org = $1 AND project_id = $2 AND run_id = $3 AND hash = $4",
        )
        .bind(scope.org_id())
        .bind(scope.project_id().to_string())
        .bind(run_id)
        .bind(hash)
        .fetch_optional(&self.pool)
        .await
        .map_err(|_| StoreError::Database)?
        .ok_or(StoreError::BlobNotFound)?;
        if digest_hex(&bytes) != hash {
            return Err(StoreError::BlobIntegrity);
        }
        Ok(bytes)
    }
}

pub(super) fn valid_log(log: &str) -> bool {
    match log {
        "coordinator" | "resources" => true,
        _ => log
            .strip_prefix("execution ")
            .is_some_and(|id| !id.is_empty() && id.parse::<u64>().is_ok()),
    }
}

pub(super) fn valid_hash(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(super) fn digest_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hash = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hash, "{byte:02x}");
    }
    hash
}

pub(super) fn now_ms() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(elapsed) => i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX),
        Err(_) => 0,
    }
}

pub(super) fn wire_log_record(record: &LogRecord) -> Result<Value, StoreError> {
    let Value::Object(record_json) = &record.record else {
        return Err(StoreError::InvalidStored("log record"));
    };
    let mut wire = Map::new();
    wire.insert("seq".to_owned(), Value::from(record.seq));
    wire.insert("recorded_at".to_owned(), Value::from(record.recorded_at));
    wire.insert("record".to_owned(), Value::Object(record_json.clone()));
    Ok(Value::Object(wire))
}

pub(super) fn wire_platform_record(record: &PlatformRecord) -> Value {
    let mut wire = Map::new();
    wire.insert("seq".to_owned(), Value::from(record.seq));
    wire.insert("recorded_at".to_owned(), Value::from(record.recorded_at));
    wire.insert("record".to_owned(), record.record.clone());
    if let (Some(execution), Some(firing)) = (record.execution, record.firing) {
        wire.insert("execution".to_owned(), Value::from(execution));
        wire.insert("firing".to_owned(), Value::from(firing));
    }
    Value::Object(wire)
}

fn locator(run_id: Uuid) -> String {
    format!("Scarlett database, run `{run_id}`")
}

fn column(value: u64) -> Result<i64, StoreError> {
    i64::try_from(value).map_err(|_| StoreError::InvalidNumber("record number"))
}

fn decode_log_record(row: &sqlx::postgres::PgRow) -> Result<LogRecord, StoreError> {
    let seq: i64 = row.try_get("seq").map_err(|_| StoreError::Database)?;
    let recorded_at: i64 = row
        .try_get("recorded_at")
        .map_err(|_| StoreError::Database)?;
    let record: Value = row.try_get("record").map_err(|_| StoreError::Database)?;
    Ok(LogRecord {
        seq: u64::try_from(seq).map_err(|_| StoreError::InvalidStored("seq"))?,
        recorded_at: u64::try_from(recorded_at)
            .map_err(|_| StoreError::InvalidStored("recorded_at"))?,
        record,
    })
}

fn decode_platform_record(row: &sqlx::postgres::PgRow) -> Result<PlatformRecord, StoreError> {
    let seq: i64 = row.try_get("seq").map_err(|_| StoreError::Database)?;
    let recorded_at: i64 = row
        .try_get("recorded_at")
        .map_err(|_| StoreError::Database)?;
    let record: Value = row.try_get("record").map_err(|_| StoreError::Database)?;
    let execution: Option<i64> = row.try_get("execution").map_err(|_| StoreError::Database)?;
    let firing: Option<i64> = row.try_get("firing").map_err(|_| StoreError::Database)?;
    Ok(PlatformRecord {
        seq: u64::try_from(seq).map_err(|_| StoreError::InvalidStored("seq"))?,
        recorded_at: u64::try_from(recorded_at)
            .map_err(|_| StoreError::InvalidStored("recorded_at"))?,
        record,
        execution: execution
            .map(|value| u64::try_from(value).map_err(|_| StoreError::InvalidStored("execution")))
            .transpose()?,
        firing: firing
            .map(|value| u64::try_from(value).map_err(|_| StoreError::InvalidStored("firing")))
            .transpose()?,
    })
}

async fn lock_base_run(
    transaction: &mut Transaction<'_, Postgres>,
    scope: &ProjectScope,
    run_id: Uuid,
) -> Result<bool, StoreError> {
    let found = sqlx::query(
        "SELECT run_id FROM public.scarlett_api_runs
         WHERE org = $1 AND project_id = $2 AND run_id = $3 FOR UPDATE",
    )
    .bind(scope.org_id())
    .bind(scope.project_id().to_string())
    .bind(run_id)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| StoreError::Database)?;
    Ok(found.is_some())
}

async fn require_base_run(
    pool: &PgPool,
    scope: &ProjectScope,
    run_id: Uuid,
) -> Result<(), StoreError> {
    let found = sqlx::query_scalar::<_, Uuid>(
        "SELECT run_id FROM public.scarlett_api_runs
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(scope.org_id())
    .bind(scope.project_id().to_string())
    .bind(run_id)
    .fetch_optional(pool)
    .await
    .map_err(|_| StoreError::Database)?;
    if found.is_none() {
        return Err(StoreError::NotFound);
    }
    Ok(())
}

async fn lock_lease(
    transaction: &mut Transaction<'_, Postgres>,
    scope: &ProjectScope,
    run_id: Uuid,
) -> Result<Option<sqlx::postgres::PgRow>, StoreError> {
    sqlx::query(
        "SELECT owner, fencing FROM public.scarlett_run_record_leases
         WHERE org = $1 AND project_id = $2 AND run_id = $3 FOR UPDATE",
    )
    .bind(scope.org_id())
    .bind(scope.project_id().to_string())
    .bind(run_id)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(|_| StoreError::Database)
}

async fn require_lease<'connection>(
    connection: impl PgExecutor<'connection>,
    scope: &ProjectScope,
    run_id: Uuid,
) -> Result<(), StoreError> {
    let found = sqlx::query_scalar::<_, Uuid>(
        "SELECT run_id FROM public.scarlett_run_record_leases
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(scope.org_id())
    .bind(scope.project_id().to_string())
    .bind(run_id)
    .fetch_optional(connection)
    .await
    .map_err(|_| StoreError::Database)?;
    if found.is_none() {
        return Err(StoreError::NotFound);
    }
    Ok(())
}

pub(crate) async fn end_lease(
    transaction: &mut Transaction<'_, Postgres>,
    scope: &ProjectScope,
    run_id: Uuid,
    owner: &str,
) -> Result<(), StoreError> {
    let Some(lease) = lock_lease(transaction, scope, run_id).await? else {
        return Ok(());
    };
    let current: Option<String> = lease.try_get("owner").map_err(|_| StoreError::Database)?;
    if current.as_deref() != Some(owner) {
        return Ok(());
    }
    let fencing: i64 = lease.try_get("fencing").map_err(|_| StoreError::Database)?;
    let next = fencing
        .checked_add(1)
        .ok_or(StoreError::InvalidNumber("fencing"))?;
    sqlx::query(
        "UPDATE public.scarlett_run_record_leases
         SET owner = NULL, acquired_at_ms = NULL, fencing = $4
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(scope.org_id())
    .bind(scope.project_id().to_string())
    .bind(run_id)
    .bind(next)
    .execute(&mut **transaction)
    .await
    .map_err(|_| StoreError::Database)?;
    Ok(())
}

fn check_owner(row: &sqlx::postgres::PgRow, owner: &str) -> Result<i64, StoreError> {
    let current: Option<String> = row.try_get("owner").map_err(|_| StoreError::Database)?;
    let fencing: i64 = row.try_get("fencing").map_err(|_| StoreError::Database)?;
    match current.as_deref() {
        Some(current) if current == owner => Ok(fencing),
        _ => Err(StoreError::StaleOwner),
    }
}
