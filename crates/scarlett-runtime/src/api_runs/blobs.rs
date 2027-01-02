use std::fmt;
use std::io::Read;
use std::str::FromStr;

use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::flow::steps::sandbox::stage_finish::MAX_FILE_BYTES;

const MAX_WORKSPACE_ENTRIES: usize = 10_000;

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

#[derive(Clone, Copy, Debug)]
pub struct RunScope<'a> {
    pub org: &'a str,
    pub project: &'a str,
    pub run_id: Uuid,
}

impl<'a> RunScope<'a> {
    pub fn new(org: &'a str, project: &'a str, run_id: Uuid) -> Self {
        Self {
            org,
            project,
            run_id,
        }
    }
}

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
    #[error("run is not in this project")]
    RunNotFound,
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

    pub async fn write(&self, run: RunScope<'_>, bytes: &[u8]) -> Result<BlobHash, BlobError> {
        let mut transaction = self.begin_write(run).await?;
        let hash = self.write_within(&mut transaction, run, bytes).await?;
        transaction.commit().await?;
        Ok(hash)
    }

    pub async fn write_within(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        run: RunScope<'_>,
        bytes: &[u8],
    ) -> Result<BlobHash, BlobError> {
        write_scoped_within(transaction, run, bytes).await
    }

    pub async fn give(
        &self,
        from: RunScope<'_>,
        to: RunScope<'_>,
        hash: &BlobHash,
    ) -> Result<(), BlobError> {
        let mut transaction = self.begin_write(to).await?;
        if !owns(&mut transaction, from, hash).await? {
            return Err(BlobError::NotOwned);
        }
        own(&mut transaction, to, hash).await?;
        transaction.commit().await?;
        Ok(())
    }

    pub async fn read(
        &self,
        run: RunScope<'_>,
        hash: &BlobHash,
    ) -> Result<Option<Vec<u8>>, BlobError> {
        sqlx::query_scalar(
            "SELECT blob.content FROM public.scarlett_api_blobs blob
             JOIN public.scarlett_api_blob_owners owner ON owner.hash = blob.hash
             WHERE owner.org = $1 AND owner.project_id = $2 AND owner.run_id = $3 AND owner.hash = $4",
        )
        .bind(run.org)
        .bind(run.project)
        .bind(run.run_id)
        .bind(hash.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(Into::into)
    }

    pub async fn put_capture(
        &self,
        run: RunScope<'_>,
        expected: &BlobHash,
        bytes: &[u8],
    ) -> Result<bool, BlobError> {
        if BlobHash::of(bytes) != *expected {
            return Ok(false);
        }
        let size = stored_usize(bytes.len())?;
        let mut transaction = self.begin_write(run).await?;
        sqlx::query(
            "INSERT INTO public.scarlett_api_artifact_captures
                 (org, project_id, run_id, hash, content, size)
             VALUES ($1, $2, $3, $4, $5, $6)
             ON CONFLICT (run_id, hash) DO NOTHING",
        )
        .bind(run.org)
        .bind(run.project)
        .bind(run.run_id)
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
        run: RunScope<'_>,
        hash: &BlobHash,
    ) -> Result<Option<Vec<u8>>, BlobError> {
        sqlx::query_scalar(
            "SELECT content FROM public.scarlett_api_artifact_captures
             WHERE org = $1 AND project_id = $2 AND run_id = $3 AND hash = $4",
        )
        .bind(run.org)
        .bind(run.project)
        .bind(run.run_id)
        .bind(hash.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(Into::into)
    }

    pub async fn delete_capture(
        &self,
        run: RunScope<'_>,
        hash: &BlobHash,
    ) -> Result<(), BlobError> {
        sqlx::query(
            "DELETE FROM public.scarlett_api_artifact_captures
             WHERE org = $1 AND project_id = $2 AND run_id = $3 AND hash = $4",
        )
        .bind(run.org)
        .bind(run.project)
        .bind(run.run_id)
        .bind(hash.as_str())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn record_capture(
        &self,
        run: RunScope<'_>,
        entry: &CaptureEntry,
    ) -> Result<(), BlobError> {
        if entry.run_id != run.run_id {
            return Err(BlobError::InvalidEntry);
        }
        let size = stored_u64(entry.size)?;
        let mut transaction = self.begin_write(run).await?;
        let exists = match entry.source {
            CaptureSource::Blob => owns(&mut transaction, run, &entry.hash).await?,
            CaptureSource::Object => sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM public.scarlett_api_artifact_captures
                 WHERE org = $1 AND project_id = $2 AND run_id = $3 AND hash = $4 AND size = $5)",
            )
            .bind(run.org).bind(run.project).bind(run.run_id)
            .bind(entry.hash.as_str()).bind(size)
            .fetch_one(&mut *transaction).await?,
        };
        if !exists {
            return Err(BlobError::NotOwned);
        }
        sqlx::query(
            "INSERT INTO public.scarlett_api_blob_captures
                 (org, project_id, run_id, stage_id, retry, relative_path, hash, size, source)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
             ON CONFLICT (run_id, stage_id, retry, relative_path) DO UPDATE
             SET hash = EXCLUDED.hash, size = EXCLUDED.size, source = EXCLUDED.source,
                 org = EXCLUDED.org, project_id = EXCLUDED.project_id",
        )
        .bind(run.org)
        .bind(run.project)
        .bind(run.run_id)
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

    pub async fn capture_bytes(
        &self,
        run: RunScope<'_>,
        entry: &CaptureEntry,
        bytes: &[u8],
    ) -> Result<bool, BlobError> {
        let mut transaction = self.begin_write(run).await?;
        let inserted = self.capture_bytes_within(&mut transaction, run, entry, bytes).await?;
        if inserted {
            transaction.commit().await?;
        } else {
            transaction.rollback().await?;
        }
        Ok(inserted)
    }

    pub(crate) async fn capture_bytes_within(
        &self,
        transaction: &mut Transaction<'_, Postgres>,
        run: RunScope<'_>,
        entry: &CaptureEntry,
        bytes: &[u8],
    ) -> Result<bool, BlobError> {
        let actual = u64::try_from(bytes.len()).map_err(|_| BlobError::InvalidEntry)?;
        if actual > MAX_FILE_BYTES || actual != entry.size
            || entry.run_id != run.run_id || BlobHash::of(bytes) != entry.hash
        {
            return Err(BlobError::InvalidEntry);
        }
        let size = stored_usize(bytes.len())?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 131))")
            .bind(format!("{}:{}:{}:{}", run.run_id, entry.stage_id, entry.retry, entry.relative_path))
            .execute(&mut **transaction)
            .await?;
        let unchanged: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM public.scarlett_api_blob_captures
             WHERE org = $1 AND project_id = $2 AND run_id = $3 AND stage_id = $4
               AND retry = $5 AND relative_path = $6 AND hash = $7 AND size = $8)",
        )
        .bind(run.org)
        .bind(run.project)
        .bind(run.run_id)
        .bind(&entry.stage_id)
        .bind(i64::from(entry.retry))
        .bind(&entry.relative_path)
        .bind(entry.hash.as_str())
        .bind(size)
        .fetch_one(&mut **transaction)
        .await?;
        if unchanged {
            return Ok(false);
        }
        store_blob(transaction, &entry.hash, bytes, size).await?;
        insert_owner(transaction, run, &entry.hash).await?;
        let inserted = sqlx::query(
            "INSERT INTO public.scarlett_api_blob_captures
                 (org, project_id, run_id, stage_id, retry, relative_path, hash, size, source)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
             ON CONFLICT (run_id, stage_id, retry, relative_path) DO UPDATE
             SET hash = EXCLUDED.hash, size = EXCLUDED.size, source = EXCLUDED.source
             WHERE scarlett_api_blob_captures.org = EXCLUDED.org
               AND scarlett_api_blob_captures.project_id = EXCLUDED.project_id
               AND (scarlett_api_blob_captures.hash, scarlett_api_blob_captures.size)
                   IS DISTINCT FROM (EXCLUDED.hash, EXCLUDED.size)",
        )
        .bind(run.org)
        .bind(run.project)
        .bind(run.run_id)
        .bind(&entry.stage_id)
        .bind(i64::from(entry.retry))
        .bind(&entry.relative_path)
        .bind(entry.hash.as_str())
        .bind(size)
        .bind(source_name(entry.source))
        .execute(&mut **transaction)
        .await?;
        Ok(inserted.rows_affected() == 1)
    }

    pub async fn list_captures(&self, run: RunScope<'_>) -> Result<Vec<CaptureEntry>, BlobError> {
        let rows = sqlx::query_as::<_, CaptureRow>(
            "SELECT run_id, stage_id, retry, relative_path, hash, size, source
             FROM public.scarlett_api_blob_captures
             WHERE org = $1 AND project_id = $2 AND run_id = $3",
        )
        .bind(run.org)
        .bind(run.project)
        .bind(run.run_id)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(CaptureEntry::try_from).collect()
    }

    pub async fn put_historical(
        &self,
        run: RunScope<'_>,
        key: &ArtifactKey,
        bytes: &[u8],
    ) -> Result<(), BlobError> {
        let size = stored_usize(bytes.len())?;
        let mut transaction = self.begin_write(run).await?;
        sqlx::query(
            "INSERT INTO public.scarlett_api_artifact_objects
                 (org, project_id, run_id, stage_id, retry, relative_path, content, size)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
             ON CONFLICT (run_id, stage_id, retry, relative_path) DO UPDATE
             SET content = EXCLUDED.content, size = EXCLUDED.size,
                 org = EXCLUDED.org, project_id = EXCLUDED.project_id",
        )
        .bind(run.org)
        .bind(run.project)
        .bind(run.run_id)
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
        run: RunScope<'_>,
        key: &ArtifactKey,
    ) -> Result<Option<Vec<u8>>, BlobError> {
        sqlx::query_scalar(
            "SELECT content FROM public.scarlett_api_artifact_objects
             WHERE org = $1 AND project_id = $2 AND run_id = $3
               AND stage_id = $4 AND retry = $5 AND relative_path = $6",
        )
        .bind(run.org)
        .bind(run.project)
        .bind(run.run_id)
        .bind(&key.stage_id)
        .bind(i64::from(key.retry))
        .bind(&key.relative_path)
        .fetch_optional(&self.pool)
        .await
        .map_err(Into::into)
    }

}

pub fn select_within_budget(
    mut entries: Vec<CaptureEntry>,
    per_file_max: u64,
    total_budget: u64,
) -> Vec<CaptureEntry> {
    entries.retain(|entry| entry.size <= per_file_max);
    entries.sort_by_key(|entry| entry.size);
    let mut used = 0u64;
    entries.retain(|entry| {
        if let Some(next) = used.checked_add(entry.size).filter(|next| *next <= total_budget) {
            used = next;
            true
        } else {
            false
        }
    });
    entries
}

pub async fn capture_workspace(
    store: &BlobStore,
    run: RunScope<'_>,
    stage_id: &str,
    retry: u32,
    root: &std::path::Path,
    per_file_max: u64,
    total_budget: u64,
) -> Result<Vec<CaptureEntry>, BlobError> {
    let root = rustix::fs::open(root, rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::DIRECTORY | rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::CLOEXEC, rustix::fs::Mode::empty()).map_err(|_| BlobError::InvalidEntry)?;
    let mut found = Vec::new();
    collect_workspace_files(&root, std::path::Path::new(""), &mut found)?;
    let per_file_max = per_file_max.min(MAX_FILE_BYTES);
    let selected = select_within_budget(found, per_file_max, total_budget);
    let mut captured = Vec::new();
    let mut used = 0u64;
    for mut entry in selected {
        let limit = per_file_max.min(total_budget - used);
        let Some(bytes) = read_capture_file(&root, std::path::Path::new(&entry.relative_path), limit)? else {
            continue;
        };
        used += bytes.len() as u64;
        entry.run_id = run.run_id;
        entry.hash = BlobHash::of(&bytes);
        entry.size = bytes.len() as u64;
        entry.stage_id = stage_id.to_owned();
        entry.retry = retry;
        entry.source = CaptureSource::Blob;
        if store.capture_bytes(run, &entry, &bytes).await? {
            captured.push(entry);
        }
    }
    Ok(captured)
}

fn read_capture_file(root: &impl std::os::fd::AsFd, path: &std::path::Path, limit: u64) -> Result<Option<Vec<u8>>, BlobError> {
    use rustix::fs::{openat2, Mode, OFlags, ResolveFlags};
    let fd = openat2(root, path, OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC, Mode::empty(), ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS).map_err(|_| BlobError::InvalidEntry)?;
    let file = std::fs::File::from(fd);
    if !file.metadata().map_err(|_| BlobError::InvalidEntry)?.is_file() {
        return Err(BlobError::InvalidEntry);
    }
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1)).read_to_end(&mut bytes).map_err(|_| BlobError::InvalidEntry)?;
    if bytes.len() as u64 > limit {
        return Ok(None);
    }
    Ok(Some(bytes))
}

fn collect_workspace_files(
    dir: &impl std::os::fd::AsFd,
    prefix: &std::path::Path,
    entries: &mut Vec<CaptureEntry>,
) -> Result<(), BlobError> {
    let mut remaining = MAX_WORKSPACE_ENTRIES;
    visit_workspace(dir, prefix, entries, &mut remaining)
}

fn visit_workspace(
    dir: &impl std::os::fd::AsFd,
    prefix: &std::path::Path,
    entries: &mut Vec<CaptureEntry>,
    remaining: &mut usize,
) -> Result<(), BlobError> {
    use rustix::fs::{Dir, FileType, Mode, OFlags, ResolveFlags, fstat, openat2};
    let listing = Dir::read_from(dir).map_err(|_| BlobError::InvalidEntry)?;
    if prefix.components().count() > 32 { return Err(BlobError::InvalidEntry); }
    for item in listing {
        let item = item.map_err(|_| BlobError::InvalidEntry)?;
        let name = item.file_name();
        if matches!(name.to_bytes(), b"." | b"..") { continue; }
        *remaining = remaining.checked_sub(1).ok_or(BlobError::InvalidEntry)?;
        let name_str = name.to_str().map_err(|_| BlobError::InvalidEntry)?;
        let relative = prefix.join(name_str);
        let fd = openat2(dir, name, OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty(), ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS).map_err(|_| BlobError::InvalidEntry)?;
        let stat = fstat(&fd).map_err(|_| BlobError::InvalidEntry)?;
        match FileType::from_raw_mode(stat.st_mode) {
            FileType::Directory => {
                let child = openat2(dir, name, OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC, Mode::empty(), ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS).map_err(|_| BlobError::InvalidEntry)?;
                visit_workspace(&child, &relative, entries, remaining)?;
            }
            FileType::RegularFile => entries.push(CaptureEntry {
                run_id: Uuid::new_v4(), stage_id: String::new(), retry: 0,
                relative_path: relative.to_string_lossy().into_owned(), hash: BlobHash::of(&[]),
                size: u64::try_from(stat.st_size).map_err(|_| BlobError::InvalidEntry)?, source: CaptureSource::Blob,
            }),
            _ => {}
        }
    }
    Ok(())
}

impl BlobStore {
    pub async fn list_historical(
        &self,
        run: RunScope<'_>,
    ) -> Result<Vec<HistoricalEntry>, BlobError> {
        let rows = sqlx::query_as::<_, HistoricalRow>(
            "SELECT stage_id, retry, relative_path, size
             FROM public.scarlett_api_artifact_objects
             WHERE org = $1 AND project_id = $2 AND run_id = $3",
        )
        .bind(run.org)
        .bind(run.project)
        .bind(run.run_id)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter().map(HistoricalRow::into_entry).collect()
    }

    async fn begin_write(&self, run: RunScope<'_>) -> Result<Transaction<'_, Postgres>, BlobError> {
        let mut transaction = self.pool.begin().await?;
        prepare_write(&mut transaction, run).await?;
        Ok(transaction)
    }
}

impl BlobStore {
    pub async fn restore_historical(
        &self,
        run: RunScope<'_>,
        entries: &[HistoricalEntry],
    ) -> Result<(), BlobError> {
        for entry in entries {
            let Some(bytes) = self.read_historical(run, &entry.key).await? else {
                continue;
            };
            self.put_historical(run, &entry.key, &bytes).await?;
        }
        Ok(())
    }
}

pub(super) async fn write_scoped_within(
    transaction: &mut Transaction<'_, Postgres>,
    run: RunScope<'_>,
    bytes: &[u8],
) -> Result<BlobHash, BlobError> {
    let hash = BlobHash::of(bytes);
    let size = stored_usize(bytes.len())?;
    prepare_write(transaction, run).await?;
    store_blob(transaction, &hash, bytes, size).await?;
    insert_owner(transaction, run, &hash).await?;
    Ok(hash)
}

async fn prepare_write(
    transaction: &mut Transaction<'_, Postgres>,
    run: RunScope<'_>,
) -> Result<(), BlobError> {
        sqlx::query("SELECT pg_advisory_xact_lock_shared(hashtextextended($1, 130))")
            .bind(run.run_id.to_string())
            .execute(&mut **transaction)
            .await?;
        let present: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM public.scarlett_api_runs
             WHERE org = $1 AND project_id = $2 AND run_id = $3)",
        )
        .bind(run.org)
        .bind(run.project)
        .bind(run.run_id)
        .fetch_one(&mut **transaction)
        .await?;
        if !present {
            return Err(BlobError::RunNotFound);
        }
        let deleted: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM public.scarlett_api_artifact_deleted_runs
             WHERE run_id = $3
               AND ((org = $1 AND project_id = $2) OR (org = '' AND project_id = '')))",
        )
        .bind(run.org)
        .bind(run.project)
        .bind(run.run_id)
        .fetch_one(&mut **transaction)
        .await?;
        if deleted {
            return Err(BlobError::RunDeleted);
        }
        Ok(())
}

pub async fn delete_for_run(
    transaction: &mut Transaction<'_, Postgres>,
    run: RunScope<'_>,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 130))")
        .bind(run.run_id.to_string())
        .execute(&mut **transaction)
        .await?;
    let hashes: Vec<String> = sqlx::query_scalar(
        "SELECT hash FROM public.scarlett_api_blob_owners
         WHERE org = $1 AND project_id = $2 AND run_id = $3
         ORDER BY hash",
    )
    .bind(run.org)
    .bind(run.project)
    .bind(run.run_id)
    .fetch_all(&mut **transaction)
    .await?;
    for hash in &hashes {
        let _: Option<String> = sqlx::query_scalar(
            "SELECT hash FROM public.scarlett_api_blobs WHERE hash = $1 FOR UPDATE",
        )
        .bind(hash.as_str())
        .fetch_optional(&mut **transaction)
        .await?;
    }
    for statement in [
        "INSERT INTO public.scarlett_api_artifact_deleted_runs (org, project_id, run_id) VALUES ($1, $2, $3) ON CONFLICT (run_id) DO NOTHING",
        "DELETE FROM public.scarlett_api_blob_captures WHERE org = $1 AND project_id = $2 AND run_id = $3",
        "DELETE FROM public.scarlett_api_artifact_captures WHERE org = $1 AND project_id = $2 AND run_id = $3",
        "DELETE FROM public.scarlett_api_artifact_objects WHERE org = $1 AND project_id = $2 AND run_id = $3",
        "DELETE FROM public.scarlett_api_blob_owners WHERE org = $1 AND project_id = $2 AND run_id = $3",
    ] {
        sqlx::query(statement)
            .bind(run.org)
            .bind(run.project)
            .bind(run.run_id)
            .execute(&mut **transaction)
            .await?;
    }
    if !hashes.is_empty() {
        sqlx::query(
            "DELETE FROM public.scarlett_api_blobs blob
             WHERE blob.hash = ANY($1)
               AND NOT EXISTS (
                   SELECT 1 FROM public.scarlett_api_blob_owners owner
                   WHERE owner.hash = blob.hash
               )",
        )
        .bind(hashes)
        .execute(&mut **transaction)
        .await?;
    }
    Ok(())
}

async fn store_blob(
    transaction: &mut Transaction<'_, Postgres>,
    hash: &BlobHash,
    bytes: &[u8],
    size: i64,
) -> Result<(), BlobError> {
    let stored: Option<String> = sqlx::query_scalar(
        "INSERT INTO public.scarlett_api_blobs (hash, content, size) VALUES ($1, $2, $3)
         ON CONFLICT (hash) DO UPDATE SET hash = EXCLUDED.hash
         WHERE scarlett_api_blobs.content = EXCLUDED.content AND scarlett_api_blobs.size = EXCLUDED.size
         RETURNING hash",
    )
    .bind(hash.as_str())
    .bind(bytes)
    .bind(size)
    .fetch_optional(&mut **transaction)
    .await?;
    if stored.is_none() {
        return Err(BlobError::InvalidEntry);
    }
    Ok(())
}

async fn insert_owner(
    transaction: &mut Transaction<'_, Postgres>,
    run: RunScope<'_>,
    hash: &BlobHash,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO public.scarlett_api_blob_owners (org, project_id, run_id, hash)
         VALUES ($1, $2, $3, $4) ON CONFLICT (run_id, hash) DO NOTHING",
    )
    .bind(run.org)
    .bind(run.project)
    .bind(run.run_id)
    .bind(hash.as_str())
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

async fn own(
    transaction: &mut Transaction<'_, Postgres>,
    run: RunScope<'_>,
    hash: &BlobHash,
) -> Result<(), BlobError> {
    let locked: Option<String> =
        sqlx::query_scalar("SELECT hash FROM public.scarlett_api_blobs WHERE hash = $1 FOR UPDATE")
            .bind(hash.as_str())
            .fetch_optional(&mut **transaction)
            .await?;
    if locked.is_none() {
        return Err(BlobError::NotOwned);
    }
    insert_owner(transaction, run, hash).await?;
    Ok(())
}

async fn owns(
    transaction: &mut Transaction<'_, Postgres>,
    run: RunScope<'_>,
    hash: &BlobHash,
) -> Result<bool, BlobError> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM public.scarlett_api_blob_owners
         WHERE org = $1 AND project_id = $2 AND run_id = $3 AND hash = $4)",
    )
    .bind(run.org)
    .bind(run.project)
    .bind(run.run_id)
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
