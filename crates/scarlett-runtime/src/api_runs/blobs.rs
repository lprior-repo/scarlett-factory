use std::fmt;
use std::str::FromStr;

use sha2::{Digest, Sha256};
use sqlx::PgPool;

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
    pub run_id: String,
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
pub struct ArtifactEntry {
    pub run_id: String,
    pub stage_id: String,
    pub retry: u32,
    pub relative_path: String,
    pub size: u64,
    pub source: ArtifactSource,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArtifactSource {
    Capture(CaptureSource),
    Historical,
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
}

#[derive(Clone)]
pub struct BlobStore {
    pool: PgPool,
}

impl BlobStore {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub async fn ensure_schema(&self) -> Result<(), BlobError> {
        sqlx::raw_sql(include_str!("../../../../migrations/0130-api-blobs.sql"))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn write(&self, bytes: &[u8]) -> Result<BlobHash, BlobError> {
        let hash = BlobHash::of(bytes);
        let size = stored_usize(bytes.len())?;
        sqlx::query(
            "INSERT INTO scarlett_api_blobs (hash, content, size) VALUES ($1, $2, $3) ON CONFLICT (hash) DO NOTHING",
        )
        .bind(hash.as_str())
        .bind(bytes)
        .bind(size)
        .execute(&self.pool)
        .await?;
        Ok(hash)
    }

    pub async fn read(&self, hash: &BlobHash) -> Result<Option<Vec<u8>>, BlobError> {
        sqlx::query_scalar("SELECT content FROM scarlett_api_blobs WHERE hash = $1")
            .bind(hash.as_str())
            .fetch_optional(&self.pool)
            .await
            .map_err(Into::into)
    }

    pub async fn put_capture(
        &self,
        run_id: &str,
        expected: &BlobHash,
        bytes: &[u8],
    ) -> Result<bool, BlobError> {
        if BlobHash::of(bytes) != *expected {
            return Ok(false);
        }
        let size = stored_usize(bytes.len())?;
        sqlx::query(
            "INSERT INTO scarlett_api_artifact_captures (run_id, hash, content, size) VALUES ($1, $2, $3, $4) ON CONFLICT (run_id, hash) DO NOTHING",
        )
        .bind(run_id)
        .bind(expected.as_str())
        .bind(bytes)
        .bind(size)
        .execute(&self.pool)
        .await?;
        Ok(true)
    }

    pub async fn read_capture(
        &self,
        run_id: &str,
        hash: &BlobHash,
    ) -> Result<Option<Vec<u8>>, BlobError> {
        sqlx::query_scalar(
            "SELECT content FROM scarlett_api_artifact_captures WHERE run_id = $1 AND hash = $2",
        )
        .bind(run_id)
        .bind(hash.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(Into::into)
    }

    pub async fn delete_capture(&self, run_id: &str, hash: &BlobHash) -> Result<(), BlobError> {
        sqlx::query("DELETE FROM scarlett_api_artifact_captures WHERE run_id = $1 AND hash = $2")
            .bind(run_id)
            .bind(hash.as_str())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn record_capture(&self, entry: &CaptureEntry) -> Result<(), BlobError> {
        let retry = stored_retry(entry.retry);
        let size = stored_u64(entry.size)?;
        sqlx::query(
            "INSERT INTO scarlett_api_blob_captures (run_id, stage_id, retry, relative_path, hash, size, source) VALUES ($1, $2, $3, $4, $5, $6, $7) ON CONFLICT (run_id, stage_id, retry, relative_path) DO UPDATE SET hash = EXCLUDED.hash, size = EXCLUDED.size, source = EXCLUDED.source",
        )
        .bind(&entry.run_id)
        .bind(&entry.stage_id)
        .bind(retry)
        .bind(&entry.relative_path)
        .bind(entry.hash.as_str())
        .bind(size)
        .bind(source_name(entry.source))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn list_captures(&self, run_id: &str) -> Result<Vec<CaptureEntry>, BlobError> {
        let rows = sqlx::query_as::<_, CaptureRow>(
            "SELECT run_id, stage_id, retry, relative_path, hash, size, source FROM scarlett_api_blob_captures WHERE run_id = $1 ORDER BY stage_id, retry, relative_path",
        )
        .bind(run_id)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(CaptureEntry::try_from).collect()
    }

    pub async fn put_historical(
        &self,
        run_id: &str,
        key: &ArtifactKey,
        bytes: &[u8],
    ) -> Result<(), BlobError> {
        let retry = stored_retry(key.retry);
        let size = stored_usize(bytes.len())?;
        sqlx::query(
            "INSERT INTO scarlett_api_artifact_objects (run_id, stage_id, retry, relative_path, content, size) VALUES ($1, $2, $3, $4, $5, $6) ON CONFLICT (run_id, stage_id, retry, relative_path) DO UPDATE SET content = EXCLUDED.content, size = EXCLUDED.size",
        )
        .bind(run_id)
        .bind(&key.stage_id)
        .bind(retry)
        .bind(&key.relative_path)
        .bind(bytes)
        .bind(size)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn read_historical(
        &self,
        run_id: &str,
        key: &ArtifactKey,
    ) -> Result<Option<Vec<u8>>, BlobError> {
        sqlx::query_scalar(
            "SELECT content FROM scarlett_api_artifact_objects WHERE run_id = $1 AND stage_id = $2 AND retry = $3 AND relative_path = $4",
        )
        .bind(run_id)
        .bind(&key.stage_id)
        .bind(stored_retry(key.retry))
        .bind(&key.relative_path)
        .fetch_optional(&self.pool)
        .await
        .map_err(Into::into)
    }

    pub async fn list_historical(&self, run_id: &str) -> Result<Vec<ArtifactEntry>, BlobError> {
        let rows = sqlx::query_as::<_, HistoricalRow>(
            "SELECT run_id, stage_id, retry, relative_path, size FROM scarlett_api_artifact_objects WHERE run_id = $1 ORDER BY stage_id, retry, relative_path",
        )
        .bind(run_id)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(HistoricalRow::into_entry).collect()
    }

    pub async fn list_artifacts(&self, run_id: &str) -> Result<Vec<ArtifactEntry>, BlobError> {
        let captures = self.list_captures(run_id).await?;
        let historical = self.list_historical(run_id).await?;
        Ok(merge_artifacts(captures, historical))
    }
}

pub fn merge_artifacts(
    captures: Vec<CaptureEntry>,
    historical: Vec<ArtifactEntry>,
) -> Vec<ArtifactEntry> {
    let mut merged = std::collections::BTreeMap::new();
    for entry in captures {
        let key = (
            entry.stage_id.clone(),
            entry.retry,
            entry.relative_path.clone(),
        );
        merged.entry(key).or_insert_with(|| ArtifactEntry {
            run_id: entry.run_id,
            stage_id: entry.stage_id,
            retry: entry.retry,
            relative_path: entry.relative_path,
            size: entry.size,
            source: ArtifactSource::Capture(entry.source),
        });
    }
    for entry in historical {
        let key = (
            entry.stage_id.clone(),
            entry.retry,
            entry.relative_path.clone(),
        );
        merged.entry(key).or_insert(entry);
    }
    merged.into_values().collect()
}

#[derive(sqlx::FromRow)]
struct CaptureRow {
    run_id: String,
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
    run_id: String,
    stage_id: String,
    retry: i64,
    relative_path: String,
    size: i64,
}

impl HistoricalRow {
    fn into_entry(self) -> Result<ArtifactEntry, BlobError> {
        Ok(ArtifactEntry {
            run_id: self.run_id,
            stage_id: self.stage_id,
            retry: parse_retry(self.retry)?,
            relative_path: self.relative_path,
            size: parse_size(self.size)?,
            source: ArtifactSource::Historical,
        })
    }
}

fn source_name(source: CaptureSource) -> &'static str {
    match source {
        CaptureSource::Blob => "blob",
        CaptureSource::Object => "object",
    }
}

fn stored_retry(retry: u32) -> i64 {
    i64::from(retry)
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
mod tests {
    use super::*;
    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
    use uuid::Uuid;

    #[test]
    fn hashes_are_lowercase_and_case_insensitive() {
        let hash = BlobHash::of(b"hello");
        assert_eq!(
            hash.as_str(),
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
        assert_eq!(
            hash.as_str()
                .to_ascii_uppercase()
                .parse::<BlobHash>()
                .unwrap(),
            hash
        );
        assert!("xyz".parse::<BlobHash>().is_err());
    }

    #[test]
    fn projection_captures_win_and_content_only_uploads_are_not_entries() {
        let capture = CaptureEntry {
            run_id: "run".into(),
            stage_id: "verify@1".into(),
            retry: 1,
            relative_path: "same.bin".into(),
            hash: BlobHash::of(b"projection"),
            size: 10,
            source: CaptureSource::Object,
        };
        let historical = ArtifactEntry {
            run_id: "run".into(),
            stage_id: "verify@1".into(),
            retry: 1,
            relative_path: "same.bin".into(),
            size: 6,
            source: ArtifactSource::Historical,
        };
        let merged = merge_artifacts(vec![capture], vec![historical]);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].size, 10);
        assert_eq!(
            merged[0].source,
            ArtifactSource::Capture(CaptureSource::Object)
        );
        assert!(merge_artifacts(vec![], vec![]).is_empty());
    }

    struct Fixture {
        admin: PgPool,
        pool: PgPool,
        schema: String,
    }

    impl Fixture {
        async fn new() -> Self {
            let url = std::env::var("SCARLETT_PG_TEST_URL")
                .expect("SCARLETT_PG_TEST_URL must name the disposable PostgreSQL database");
            let options = PgConnectOptions::from_str(&url).expect("valid PostgreSQL URL");
            assert!(matches!(
                options.get_host(),
                "127.0.0.1" | "localhost" | "::1"
            ));
            let admin = PgPoolOptions::new()
                .max_connections(1)
                .connect(&url)
                .await
                .expect("connect PostgreSQL");
            let schema = format!("fb07_blobs_{}", Uuid::new_v4().simple());
            sqlx::query(&format!("CREATE SCHEMA {schema}"))
                .execute(&admin)
                .await
                .expect("create schema");
            let options = options.options([("search_path", schema.as_str())]);
            let pool = PgPoolOptions::new()
                .max_connections(2)
                .connect_with(options)
                .await
                .expect("connect schema");
            let migration = include_str!("../../../../migrations/0130-api-blobs.sql");
            sqlx::raw_sql(migration)
                .execute(&pool)
                .await
                .expect("install migration");
            Self {
                admin,
                pool,
                schema,
            }
        }

        async fn close(self) {
            self.pool.close().await;
            sqlx::query(&format!("DROP SCHEMA {} CASCADE", self.schema))
                .execute(&self.admin)
                .await
                .expect("drop schema");
            self.admin.close().await;
        }
    }

    #[tokio::test]
    async fn postgres_store_is_idempotent_and_separates_capture_namespaces() {
        let fixture = Fixture::new().await;
        let store = BlobStore::new(fixture.pool.clone());
        let hash = store.write(b"hello").await.unwrap();
        assert_eq!(store.write(b"hello").await.unwrap(), hash);
        assert_eq!(
            store.read(&hash).await.unwrap().as_deref(),
            Some(b"hello".as_slice())
        );
        assert!(
            !store
                .put_capture("run-a", &hash, b"mismatch")
                .await
                .unwrap()
        );
        assert!(store.put_capture("run-a", &hash, b"hello").await.unwrap());
        assert!(store.put_capture("run-a", &hash, b"hello").await.unwrap());
        assert_eq!(
            store.read_capture("run-a", &hash).await.unwrap().as_deref(),
            Some(b"hello".as_slice())
        );
        assert_eq!(store.read_capture("run-b", &hash).await.unwrap(), None);
        let key = ArtifactKey {
            stage_id: "verify@1".into(),
            retry: 1,
            relative_path: "src/lib.rs".into(),
        };
        store
            .put_historical("run-a", &key, b"legacy")
            .await
            .unwrap();
        store
            .record_capture(&CaptureEntry {
                run_id: "run-a".into(),
                stage_id: key.stage_id.clone(),
                retry: 1,
                relative_path: key.relative_path.clone(),
                hash: hash.clone(),
                size: 5,
                source: CaptureSource::Blob,
            })
            .await
            .unwrap();
        let entries = store.list_artifacts("run-a").await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].source,
            ArtifactSource::Capture(CaptureSource::Blob)
        );
        assert_eq!(
            store
                .read_historical("run-a", &key)
                .await
                .unwrap()
                .as_deref(),
            Some(b"legacy".as_slice())
        );
        store.delete_capture("run-a", &hash).await.unwrap();
        assert_eq!(store.read_capture("run-a", &hash).await.unwrap(), None);
        assert_eq!(
            store.read(&hash).await.unwrap().as_deref(),
            Some(b"hello".as_slice())
        );
        fixture.close().await;
    }

    #[tokio::test]
    async fn postgres_migration_survives_reopen_and_reapply() {
        let fixture = Fixture::new().await;
        let store = BlobStore::new(fixture.pool.clone());
        store.ensure_schema().await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, Option<String>>(
                "SELECT to_regclass('scarlett_api_blob_captures')::text"
            )
            .fetch_one(&fixture.pool)
            .await
            .unwrap()
            .as_deref(),
            Some("scarlett_api_blob_captures")
        );
        let hash = store.write(b"persistent").await.unwrap();
        fixture.pool.close().await;
        let url = std::env::var("SCARLETT_PG_TEST_URL").unwrap();
        let options = PgConnectOptions::from_str(&url)
            .unwrap()
            .options([("search_path", fixture.schema.clone())]);
        let reopened = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .unwrap();
        let store = BlobStore::new(reopened.clone());
        store.ensure_schema().await.unwrap();
        assert_eq!(
            store.read(&hash).await.unwrap().as_deref(),
            Some(b"persistent".as_slice())
        );
        reopened.close().await;
        sqlx::query(&format!("DROP SCHEMA {} CASCADE", fixture.schema))
            .execute(&fixture.admin)
            .await
            .unwrap();
        fixture.admin.close().await;
    }
}
