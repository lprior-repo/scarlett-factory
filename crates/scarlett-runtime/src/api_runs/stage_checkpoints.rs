use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::Scope;
use super::blobs::{BlobError, BlobHash, BlobStore, CaptureEntry, CaptureSource, RunScope};
use crate::flow::store::types::StepKey;

pub(crate) async fn begin(pool: &PgPool, key: StepKey) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "INSERT INTO public.scarlett_stage_checkpoint_intents
         (org, project_id, run_id, execution, firing, attempt)
         SELECT org, project_id, run_id, $2, $3, $4 FROM public.scarlett_api_runs WHERE run_id=$1
         ON CONFLICT DO NOTHING",
    ).bind(key.run_id).bind(key.execution).bind(key.firing).bind(key.attempt)
        .execute(pool).await?;
    Ok(result.rows_affected() == 1)
}

pub(crate) async fn finish(pool: &PgPool, key: StepKey, parent: &str, sha: &str, branch: &str) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE public.scarlett_stage_checkpoint_intents SET parent_sha=$5, checkpoint_sha=$6, branch=$7
         WHERE run_id=$1 AND execution=$2 AND firing=$3 AND attempt=$4 AND checkpoint_sha IS NULL",
    ).bind(key.run_id).bind(key.execution).bind(key.firing).bind(key.attempt)
        .bind(parent).bind(sha).bind(branch).execute(pool).await?;
    Ok(result.rows_affected() == 1)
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
    pub artifact_warning: bool,
    pub files: Vec<(String, Vec<u8>)>,
}

impl Capture {
    pub(crate) async fn record(
        &self, pool: &PgPool, tx: &mut Transaction<'_, Postgres>, key: StepKey,
    ) -> Result<(), BlobError> {
        let run = RunScope::new(&self.org, &self.project, key.run_id);
        let store = BlobStore::new(pool.clone());
        let diff = store.write_within(tx, run, &self.diff).await?;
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
                 stage_id, parent_sha, diff_hash, diff_truncated, artifact_warning, recorded_at)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,clock_timestamp())
             ON CONFLICT (org, project_id, run_id, execution, firing, attempt) DO UPDATE
             SET artifact_warning = scarlett_api_run_stage_checkpoints.artifact_warning
             WHERE scarlett_api_run_stage_checkpoints.checkpoint_sha = EXCLUDED.checkpoint_sha
               AND scarlett_api_run_stage_checkpoints.branch = EXCLUDED.branch
               AND scarlett_api_run_stage_checkpoints.stage_id IS NOT DISTINCT FROM EXCLUDED.stage_id
               AND scarlett_api_run_stage_checkpoints.parent_sha IS NOT DISTINCT FROM EXCLUDED.parent_sha
               AND scarlett_api_run_stage_checkpoints.diff_hash IS NOT DISTINCT FROM EXCLUDED.diff_hash
               AND scarlett_api_run_stage_checkpoints.diff_truncated = EXCLUDED.diff_truncated
               AND scarlett_api_run_stage_checkpoints.artifact_warning = EXCLUDED.artifact_warning",
        )
        .bind(&self.org).bind(&self.project).bind(key.run_id)
        .bind(key.execution).bind(key.firing).bind(key.attempt).bind(&self.sha).bind(&self.branch)
        .bind(&self.stage_id).bind(&self.parent).bind(diff.as_str())
        .bind(self.truncated).bind(self.artifact_warning)
        .execute(&mut **tx).await?;
        if result.rows_affected() != 1 {
            return Err(BlobError::InvalidEntry);
        }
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
    pub artifact_warning: bool,
    pub attempt: i32,
    pub recorded_at: DateTime<Utc>,
}

pub async fn list(pool: &PgPool, scope: &Scope, run: Uuid) -> Result<Vec<Checkpoint>, sqlx::Error> {
    sqlx::query_as(
        "SELECT stage_id, checkpoint_sha, branch, parent_sha, diff_hash, diff_truncated,
                artifact_warning, attempt, recorded_at
         FROM public.scarlett_api_run_stage_checkpoints
         WHERE org=$1 AND project_id=$2 AND run_id=$3 AND stage_id IS NOT NULL
         ORDER BY recorded_at, execution, firing, attempt LIMIT $4",
    )
    .bind(scope.org()).bind(scope.project()).bind(run)
    .bind(i64::from(scarlett_flow::limits::MAX_LOG_RECORDS as u32))
    .fetch_all(pool).await
}
