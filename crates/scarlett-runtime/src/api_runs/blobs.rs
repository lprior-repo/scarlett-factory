use std::fmt;
use std::str::FromStr;

use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

#[derive(Clone, Debug, Eq, PartialEq, Hash, PartialOrd, Ord)]
pub struct BlobHash(String);

impl BlobHash {
    pub fn of(bytes: &[u8]) -> Self {
        Self(hex(&Sha256::digest(bytes)))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for BlobHash {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for BlobHash {
    type Err = InvalidBlobHash;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(InvalidBlobHash);
        }
        Ok(Self(value.to_ascii_lowercase()))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvalidBlobHash;

impl fmt::Display for InvalidBlobHash {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("blob hash must contain exactly 64 hexadecimal characters")
    }
}

impl std::error::Error for InvalidBlobHash {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CaptureEntry {
    pub run_id: Uuid,
    pub stage_id: String,
    pub retry: u32,
    pub relative_path: String,
    pub hash: BlobHash,
    pub size: u64,
    pub source: CaptureSource,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CaptureSource {
    Blob,
    Object,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HistoricalEntry {
    pub key: ArtifactKey,
    pub size: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ArtifactKey {
    pub stage_id: String,
    pub retry: u32,
    pub relative_path: String,
}

#[derive(Debug, thiserror::Error)]
pub enum BlobError {
    #[error("database: {0}")]
    Database(#[from] sqlx::Error),
    #[error("invalid stored artifact entry")]
    InvalidEntry,
    #[error("run was deleted")]
    RunDeleted,
    #[error("run does not own the blob")]
    NotOwned,
}

#[derive(Clone)]
pub struct BlobStore {
    pool: PgPool,
}

impl BlobStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn write(&self, run_id: Uuid, bytes: &[u8]) -> Result<BlobHash, BlobError> {
        let hash = BlobHash::of(bytes);
        let size = stored_usize(bytes.len())?;
        let mut transaction = self.begin_write(run_id).await?;
        sqlx::query(
            "INSERT INTO public.scarlett_api_blobs (hash, content, size) VALUES ($1, $2, $3) ON CONFLICT (hash) DO NOTHING",
        )
        .bind(hash.as_str())
        .bind(bytes)
        .bind(size)
        .execute(&mut *transaction)
        .await?;
        own(&mut transaction, run_id, &hash).await?;
        transaction.commit().await?;
        Ok(hash)
    }

    pub async fn give(&self, from: Uuid, to: Uuid, hash: &BlobHash) -> Result<(), BlobError> {
        let mut transaction = self.begin_write(to).await?;
        if !owns(&mut transaction, from, hash).await? {
            return Err(BlobError::NotOwned);
        }
        own(&mut transaction, to, hash).await?;
        transaction.commit().await?;
        Ok(())
    }

    pub async fn read(&self, run_id: Uuid, hash: &BlobHash) -> Result<Option<Vec<u8>>, BlobError> {
        sqlx::query_scalar(
            "SELECT blob.content FROM public.scarlett_api_blobs blob JOIN public.scarlett_api_blob_owners owner ON owner.hash = blob.hash WHERE owner.run_id = $1 AND owner.hash = $2",
        )
        .bind(run_id)
        .bind(hash.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(Into::into)
    }

    pub async fn put_capture(
        &self,
        run_id: Uuid,
        expected: &BlobHash,
        bytes: &[u8],
    ) -> Result<bool, BlobError> {
        if BlobHash::of(bytes) != *expected {
            return Ok(false);
        }
        let size = stored_usize(bytes.len())?;
        let mut transaction = self.begin_write(run_id).await?;
        sqlx::query(
            "INSERT INTO public.scarlett_api_artifact_captures (run_id, hash, content, size) VALUES ($1, $2, $3, $4) ON CONFLICT (run_id, hash) DO NOTHING",
        )
        .bind(run_id)
        .bind(expected.as_str())
        .bind(bytes)
        .bind(size)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(true)
    }

    pub async fn read_capture(
        &self,
        run_id: Uuid,
        hash: &BlobHash,
    ) -> Result<Option<Vec<u8>>, BlobError> {
        sqlx::query_scalar(
            "SELECT content FROM public.scarlett_api_artifact_captures WHERE run_id = $1 AND hash = $2",
        )
        .bind(run_id)
        .bind(hash.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(Into::into)
    }

    pub async fn delete_capture(&self, run_id: Uuid, hash: &BlobHash) -> Result<(), BlobError> {
        sqlx::query(
            "DELETE FROM public.scarlett_api_artifact_captures WHERE run_id = $1 AND hash = $2",
        )
        .bind(run_id)
        .bind(hash.as_str())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn record_capture(&self, entry: &CaptureEntry) -> Result<(), BlobError> {
        let size = stored_u64(entry.size)?;
        let mut transaction = self.begin_write(entry.run_id).await?;
        if entry.source == CaptureSource::Blob
            && !owns(&mut transaction, entry.run_id, &entry.hash).await?
        {
            return Err(BlobError::NotOwned);
        }
        sqlx::query(
            "INSERT INTO public.scarlett_api_blob_captures (run_id, stage_id, retry, relative_path, hash, size, source) VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT (run_id, stage_id, retry, relative_path) DO UPDATE SET hash = EXCLUDED.hash, size = EXCLUDED.size, source = EXCLUDED.source",
        )
        .bind(entry.run_id)
        .bind(&entry.stage_id)
        .bind(i64::from(entry.retry))
        .bind(&entry.relative_path)
        .bind(entry.hash.as_str())
        .bind(size)
        .bind(source_name(entry.source))
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    pub async fn list_captures(&self, run_id: Uuid) -> Result<Vec<CaptureEntry>, BlobError> {
        let rows = sqlx::query_as::<_, CaptureRow>(
            "SELECT run_id, stage_id, retry, relative_path, hash, size, source FROM public.scarlett_api_blob_captures WHERE run_id = $1",
        )
        .bind(run_id)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(CaptureEntry::try_from).collect()
    }

    pub async fn put_historical(
        &self,
        run_id: Uuid,
        key: &ArtifactKey,
        bytes: &[u8],
    ) -> Result<(), BlobError> {
        let size = stored_usize(bytes.len())?;
        let mut transaction = self.begin_write(run_id).await?;
        sqlx::query(
            "INSERT INTO public.scarlett_api_artifact_objects (run_id, stage_id, retry, relative_path, content, size) VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (run_id, stage_id, retry, relative_path) DO UPDATE SET content = EXCLUDED.content, size = EXCLUDED.size",
        )
        .bind(run_id)
        .bind(&key.stage_id)
        .bind(i64::from(key.retry))
        .bind(&key.relative_path)
        .bind(bytes)
        .bind(size)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    pub async fn read_historical(
        &self,
        run_id: Uuid,
        key: &ArtifactKey,
    ) -> Result<Option<Vec<u8>>, BlobError> {
        sqlx::query_scalar(
            "SELECT content FROM public.scarlett_api_artifact_objects WHERE run_id = $1 AND stage_id = $2 AND retry = $3 AND relative_path = $4",
        )
        .bind(run_id)
        .bind(&key.stage_id)
        .bind(i64::from(key.retry))
        .bind(&key.relative_path)
        .fetch_optional(&self.pool)
        .await
        .map_err(Into::into)
    }

    pub async fn list_historical(&self, run_id: Uuid) -> Result<Vec<HistoricalEntry>, BlobError> {
        let rows = sqlx::query_as::<_, HistoricalRow>(
            "SELECT stage_id, retry, relative_path, size FROM public.scarlett_api_artifact_objects WHERE run_id = $1",
        )
        .bind(run_id)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(HistoricalRow::into_entry).collect()
    }

    async fn begin_write(&self, run_id: Uuid) -> Result<Transaction<'_, Postgres>, BlobError> {
        let mut transaction = self.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock_shared(hashtextextended($1, 130))")
            .bind(run_id.to_string())
            .execute(&mut *transaction)
            .await?;
        let deleted: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM public.scarlett_api_artifact_deleted_runs WHERE run_id = $1)",
        )
        .bind(run_id)
        .fetch_one(&mut *transaction)
        .await?;
        if deleted {
            return Err(BlobError::RunDeleted);
        }
        Ok(transaction)
    }
}

pub async fn delete_for_run(
    transaction: &mut Transaction<'_, Postgres>,
    run_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 130))")
        .bind(run_id.to_string())
        .execute(&mut **transaction)
        .await?;
    for statement in [
        "INSERT INTO public.scarlett_api_artifact_deleted_runs (run_id) VALUES ($1) ON CONFLICT (run_id) DO NOTHING",
        "DELETE FROM public.scarlett_api_blob_captures WHERE run_id = $1",
        "DELETE FROM public.scarlett_api_artifact_captures WHERE run_id = $1",
        "DELETE FROM public.scarlett_api_artifact_objects WHERE run_id = $1",
        "DELETE FROM public.scarlett_api_blob_owners WHERE run_id = $1",
    ] {
        sqlx::query(statement)
            .bind(run_id)
            .execute(&mut **transaction)
            .await?;
    }
    Ok(())
}

async fn own(
    transaction: &mut Transaction<'_, Postgres>,
    run_id: Uuid,
    hash: &BlobHash,
) -> Result<(), BlobError> {
    sqlx::query(
        "INSERT INTO public.scarlett_api_blob_owners (run_id, hash) VALUES ($1, $2) ON CONFLICT (run_id, hash) DO NOTHING",
    )
    .bind(run_id)
    .bind(hash.as_str())
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

async fn owns(
    transaction: &mut Transaction<'_, Postgres>,
    run_id: Uuid,
    hash: &BlobHash,
) -> Result<bool, BlobError> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM public.scarlett_api_blob_owners WHERE run_id = $1 AND hash = $2)",
    )
    .bind(run_id)
    .bind(hash.as_str())
    .fetch_one(&mut **transaction)
    .await
    .map_err(Into::into)
}

#[derive(sqlx::FromRow)]
struct CaptureRow {
    run_id: Uuid,
    stage_id: String,
    retry: i64,
    relative_path: String,
    hash: String,
    size: i64,
    source: String,
}

impl TryFrom<CaptureRow> for CaptureEntry {
    type Error = BlobError;

    fn try_from(row: CaptureRow) -> Result<Self, Self::Error> {
        Ok(Self {
            run_id: row.run_id,
            stage_id: row.stage_id,
            retry: parse_retry(row.retry)?,
            relative_path: row.relative_path,
            hash: row.hash.parse().map_err(|_| BlobError::InvalidEntry)?,
            size: parse_size(row.size)?,
            source: match row.source.as_str() {
                "blob" => CaptureSource::Blob,
                "object" => CaptureSource::Object,
                _ => return Err(BlobError::InvalidEntry),
            },
        })
    }
}

#[derive(sqlx::FromRow)]
struct HistoricalRow {
    stage_id: String,
    retry: i64,
    relative_path: String,
    size: i64,
}

impl HistoricalRow {
    fn into_entry(self) -> Result<HistoricalEntry, BlobError> {
        Ok(HistoricalEntry {
            key: ArtifactKey {
                stage_id: self.stage_id,
                retry: parse_retry(self.retry)?,
                relative_path: self.relative_path,
            },
            size: parse_size(self.size)?,
        })
    }
}

fn source_name(source: CaptureSource) -> &'static str {
    match source {
        CaptureSource::Blob => "blob",
        CaptureSource::Object => "object",
    }
}

fn stored_u64(size: u64) -> Result<i64, BlobError> {
    i64::try_from(size).map_err(|_| BlobError::InvalidEntry)
}

fn stored_usize(size: usize) -> Result<i64, BlobError> {
    i64::try_from(size).map_err(|_| BlobError::InvalidEntry)
}

fn parse_retry(retry: i64) -> Result<u32, BlobError> {
    u32::try_from(retry).map_err(|_| BlobError::InvalidEntry)
}

fn parse_size(size: i64) -> Result<u64, BlobError> {
    u64::try_from(size).map_err(|_| BlobError::InvalidEntry)
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(DIGITS[usize::from(byte >> 4)] as char);
        output.push(DIGITS[usize::from(byte & 15)] as char);
    }
    output
}

#[cfg(test)]
#[path = "blobs-tests.rs"]
mod tests;
