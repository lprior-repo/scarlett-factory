use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::Scope;
use super::blobs::{BlobError, BlobHash, BlobStore, CaptureEntry, CaptureSource, RunScope};
use crate::flow::store::types::StepKey;

pub(crate) async fn begin(pool: &PgPool, key: StepKey, claim_no: i64, outcome: &str) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let eligible: Option<(Option<String>,)> = sqlx::query_as(
        "SELECT signal FROM flow.step WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4 AND state='running' AND claim_no=$5 AND claim_until > clock_timestamp() FOR UPDATE",
    ).bind(key.run_id).bind(key.execution).bind(key.firing).bind(key.attempt).bind(claim_no).fetch_optional(&mut *tx).await?;
    if !matches!(eligible, Some((None,))) { return Ok(false); }
    let result = sqlx::query(
        "INSERT INTO public.scarlett_stage_checkpoint_intents
         (org, project_id, run_id, execution, firing, attempt, outcome)
         SELECT org, project_id, run_id, $2, $3, $4, $5 FROM public.scarlett_api_runs WHERE run_id=$1
         ON CONFLICT DO NOTHING",
    ).bind(key.run_id).bind(key.execution).bind(key.firing).bind(key.attempt).bind(outcome)
        .execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(result.rows_affected() == 1)
}

pub(crate) async fn finish(pool: &PgPool, key: StepKey, claim_no: i64, parent: &str, sha: &str, branch: &str) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE public.scarlett_stage_checkpoint_intents SET parent_sha=$5, checkpoint_sha=$6, branch=$7
         WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4 AND checkpoint_sha IS NULL
         AND EXISTS (SELECT 1 FROM flow.step s WHERE s.run_id=$1 AND s.execution=$2 AND s.firing=$3 AND s.attempt=$4 AND s.state='running' AND s.claim_no=$8 AND s.claim_until > clock_timestamp())",
    ).bind(key.run_id).bind(key.execution).bind(key.firing).bind(key.attempt)
        .bind(parent).bind(sha).bind(branch).bind(claim_no).execute(pool).await?;
    Ok(result.rows_affected() == 1)
}

pub(crate) async fn recover(pool: &PgPool, key: StepKey, claim_no: i64, path: &std::path::Path) -> Result<Option<String>, sqlx::Error> {
    let existing: Option<(Option<String>, String)> = sqlx::query_as(
        "SELECT checkpoint_sha, outcome FROM public.scarlett_stage_checkpoint_intents WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4",
    ).bind(key.run_id).bind(key.execution).bind(key.firing).bind(key.attempt).fetch_optional(pool).await?;
    let Some((sha, outcome)) = existing else { return Ok(None); };
    if sha.is_some() { return Ok(Some(outcome)); }
    let checkpoint = super::git_materializer::find_checkpoint(path, key.into()).await
        .map_err(|error| sqlx::Error::Protocol(format!("checkpoint recovery failed: {error}")))?;
    let Some((parent, sha)) = checkpoint else { return Ok(None); };
    let branch = super::git_materializer::run_branch(key.run_id);
    if finish(pool, key, claim_no, &parent, &sha, &branch).await? { Ok(Some(outcome)) } else { Ok(None) }
}

#[derive(Clone, Copy, Debug)]
pub struct StageAttempt {
    pub run_id: Uuid,
    pub execution: i32,
    pub firing: i64,
    pub attempt: i32,
}

impl From<StepKey> for StageAttempt {
    fn from(key: StepKey) -> Self {
        Self { run_id: key.run_id, execution: key.execution, firing: key.firing, attempt: key.attempt }
    }
}

pub(crate) struct Capture {
    pub org: String,
    pub project: String,
    pub stage_id: String,
    pub parent: String,
    pub sha: String,
    pub branch: String,
    pub diff: Vec<u8>,
    pub truncated: bool,
    pub base: String,
    pub run_diff: Vec<u8>,
    pub run_truncated: bool,
    pub artifact_warning: bool,
    pub files: Vec<(String, Vec<u8>)>,
    pub oversized: Vec<(String, u64)>,
}

impl Capture {
    pub(crate) async fn record(
        &self, pool: &PgPool, tx: &mut Transaction<'_, Postgres>, key: StepKey,
    ) -> Result<(), BlobError> {
        let run = RunScope::new(&self.org, &self.project, key.run_id);
        let store = BlobStore::new(pool.clone());
        let diff = store.write_within(tx, run, &self.diff).await?;
        let run_diff = store.write_within(tx, run, &self.run_diff).await?;
        let retry = u32::try_from(key.attempt).map_err(|_| BlobError::InvalidEntry)?;
        for (path, bytes) in &self.files {
            let entry = CaptureEntry {
                run_id: key.run_id, stage_id: self.stage_id.clone(), retry,
                relative_path: path.clone(), hash: BlobHash::of(bytes),
                size: u64::try_from(bytes.len()).map_err(|_| BlobError::InvalidEntry)?,
                source: CaptureSource::Blob,
            };
            store.capture_bytes_within(tx, run, &entry, bytes).await?;
        }
        let result = sqlx::query(
            "INSERT INTO public.scarlett_api_run_stage_checkpoints
                (org, project_id, run_id, execution, firing, attempt, checkpoint_sha, branch,
                 stage_id, parent_sha, diff_hash, diff_truncated, artifact_warning, recorded_at,
                 base_sha, run_diff_hash, run_diff_truncated)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,clock_timestamp(),$14,$15,$16)
             ON CONFLICT (org, project_id, run_id, execution, firing, attempt) DO UPDATE
             SET artifact_warning = scarlett_api_run_stage_checkpoints.artifact_warning
             WHERE scarlett_api_run_stage_checkpoints.checkpoint_sha = EXCLUDED.checkpoint_sha
               AND scarlett_api_run_stage_checkpoints.branch = EXCLUDED.branch
               AND scarlett_api_run_stage_checkpoints.stage_id IS NOT DISTINCT FROM EXCLUDED.stage_id
               AND scarlett_api_run_stage_checkpoints.parent_sha IS NOT DISTINCT FROM EXCLUDED.parent_sha
               AND scarlett_api_run_stage_checkpoints.diff_hash IS NOT DISTINCT FROM EXCLUDED.diff_hash
               AND scarlett_api_run_stage_checkpoints.diff_truncated = EXCLUDED.diff_truncated
               AND scarlett_api_run_stage_checkpoints.base_sha IS NOT DISTINCT FROM EXCLUDED.base_sha
               AND scarlett_api_run_stage_checkpoints.run_diff_hash IS NOT DISTINCT FROM EXCLUDED.run_diff_hash
               AND scarlett_api_run_stage_checkpoints.run_diff_truncated IS NOT DISTINCT FROM EXCLUDED.run_diff_truncated
               AND scarlett_api_run_stage_checkpoints.artifact_warning = EXCLUDED.artifact_warning",
        )
        .bind(&self.org).bind(&self.project).bind(key.run_id)
        .bind(key.execution).bind(key.firing).bind(key.attempt).bind(&self.sha).bind(&self.branch)
        .bind(&self.stage_id).bind(&self.parent).bind(diff.as_str())
        .bind(self.truncated).bind(self.artifact_warning)
        .bind(&self.base).bind(run_diff.as_str()).bind(self.run_truncated)
        .execute(&mut **tx).await?;
        if result.rows_affected() != 1 {
            return Err(BlobError::InvalidEntry);
        }
        super::artifact_notices::record(tx, run, &self.oversized, crate::flow::steps::sandbox::stage_finish::MAX_FILE_BYTES).await?;
        Ok(())
    }
}

#[derive(Debug, Serialize, sqlx::FromRow)]
pub struct Checkpoint {
    pub stage_id: Option<String>,
    pub checkpoint_sha: String,
    pub branch: String,
    pub parent_sha: Option<String>,
    pub diff_hash: Option<String>,
    pub diff_truncated: bool,
    pub base_sha: Option<String>,
    pub run_diff_hash: Option<String>,
    pub run_diff_truncated: Option<bool>,
    pub artifact_warning: bool,
    pub attempt: i32,
    pub recorded_at: DateTime<Utc>,
}

pub async fn list(pool: &PgPool, scope: &Scope, run: Uuid) -> Result<Vec<Checkpoint>, sqlx::Error> {
    sqlx::query_as(
        "SELECT stage_id, checkpoint_sha, branch, parent_sha, diff_hash, diff_truncated,
                base_sha, run_diff_hash, run_diff_truncated, artifact_warning, attempt, recorded_at
         FROM public.scarlett_api_run_stage_checkpoints
         WHERE org=$1 AND project_id=$2 AND run_id=$3 AND stage_id IS NOT NULL
         ORDER BY recorded_at, execution, firing, attempt LIMIT $4",
    )
    .bind(scope.org()).bind(scope.project()).bind(run)
    .bind(i64::from(scarlett_flow::limits::MAX_LOG_RECORDS as u32))
    .fetch_all(pool).await
}
