use chrono::{DateTime, Utc};
use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use super::blobs::BlobHash;

const MAX_DETAIL: usize = 512;
const MAX_SHA: usize = 128;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChangeState {
    Pending,
    Captured,
    Unavailable,
}

impl ChangeState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Captured => "captured",
            Self::Unavailable => "unavailable",
        }
    }

    fn parse(value: &str) -> Result<Self, sqlx::Error> {
        match value {
            "pending" => Ok(Self::Pending),
            "captured" => Ok(Self::Captured),
            "unavailable" => Ok(Self::Unavailable),
            _ => Err(sqlx::Error::Protocol("invalid run change state".to_owned())),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RunChange {
    pub base_commit: Option<String>,
    pub base_state: ChangeState,
    pub final_sha: Option<String>,
    pub final_diff_hash: Option<BlobHash>,
    pub final_state: ChangeState,
    pub final_truncated: bool,
    pub final_patch_cut: Option<bool>,
    pub final_content_unavailable: Option<bool>,
    pub final_ignored_content_present: Option<bool>,
    pub concluded_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BaseCapture {
    Captured(String),
    Unavailable(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FinalCapture {
    Captured {
        sha: String,
        diff: BlobHash,
        concluded_at: DateTime<Utc>,
        truncated: bool,
        patch_cut: bool,
        content_unavailable: bool,
        ignored_content_present: bool,
    },
    Unavailable(String),
}

fn invalid(message: &str) -> sqlx::Error {
    sqlx::Error::Protocol(message.to_owned())
}

fn valid_sha(sha: &str) -> Result<(), sqlx::Error> {
    if sha.len() < 4 || sha.len() > MAX_SHA || !sha.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(invalid("invalid commit id"));
    }
    Ok(())
}

fn valid_detail(detail: &str) -> Result<&str, sqlx::Error> {
    let detail = detail.trim();
    if detail.is_empty() || detail.len() > MAX_DETAIL || detail.chars().any(char::is_control) {
        return Err(invalid("invalid run change detail"));
    }
    Ok(detail)
}

pub async fn scope_for(
    pool: &PgPool,
    run_id: Uuid,
) -> Result<Option<(String, String)>, sqlx::Error> {
    sqlx::query_as::<_, (String, String)>(
        "SELECT org, project_id FROM public.scarlett_api_runs WHERE run_id = $1",
    )
    .bind(run_id)
    .fetch_optional(pool)
    .await
}

pub async fn get(
    pool: &PgPool,
    org: &str,
    project: &str,
    run_id: Uuid,
) -> Result<Option<RunChange>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT base_commit, base_state, final_sha, final_diff_hash, final_state, final_truncated,
                final_patch_cut, final_content_unavailable, final_ignored_content_present,
                concluded_at
         FROM public.scarlett_api_run_changes
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(org)
    .bind(project)
    .bind(run_id)
    .fetch_optional(pool)
    .await?;
    decode(row)
}

pub async fn get_within(
    transaction: &mut Transaction<'_, Postgres>,
    org: &str,
    project: &str,
    run_id: Uuid,
) -> Result<Option<RunChange>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT base_commit, base_state, final_sha, final_diff_hash, final_state, final_truncated,
                final_patch_cut, final_content_unavailable, final_ignored_content_present,
                concluded_at
         FROM public.scarlett_api_run_changes
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(org)
    .bind(project)
    .bind(run_id)
    .fetch_optional(&mut **transaction)
    .await?;
    decode(row)
}

fn decode(
    row: Option<sqlx::postgres::PgRow>,
) -> Result<Option<RunChange>, sqlx::Error> {
    row.map(|row| {
        let hash = row
            .try_get::<Option<String>, _>("final_diff_hash")?
            .map(|hash| {
                hash.parse()
                    .map_err(|_| invalid("invalid stored final diff hash"))
            })
            .transpose()?;
        Ok(RunChange {
            base_commit: row.try_get("base_commit")?,
            base_state: ChangeState::parse(row.try_get("base_state")?)?,
            final_sha: row.try_get("final_sha")?,
            final_diff_hash: hash,
            final_state: ChangeState::parse(row.try_get("final_state")?)?,
            final_truncated: row.try_get("final_truncated")?,
            final_patch_cut: row.try_get("final_patch_cut")?,
            final_content_unavailable: row.try_get("final_content_unavailable")?,
            final_ignored_content_present: row.try_get("final_ignored_content_present")?,
            concluded_at: row.try_get("concluded_at")?,
        })
    })
    .transpose()
}

pub async fn record_base(
    pool: &PgPool,
    run_id: Uuid,
    capture: &BaseCapture,
) -> Result<(), sqlx::Error> {
    let mut transaction = pool.begin().await?;
    record_base_within(&mut transaction, run_id, capture).await?;
    transaction.commit().await?;
    Ok(())
}

pub async fn record_base_within(
    transaction: &mut Transaction<'_, Postgres>,
    run_id: Uuid,
    capture: &BaseCapture,
) -> Result<(), sqlx::Error> {
    let (sha, state, detail) = match capture {
        BaseCapture::Captured(sha) => {
            valid_sha(sha)?;
            (Some(sha.as_str()), ChangeState::Captured, None)
        }
        BaseCapture::Unavailable(detail) => {
            (None, ChangeState::Unavailable, Some(valid_detail(detail)?))
        }
    };
    sqlx::query(
        "WITH target AS (
             SELECT org, project_id, run_id FROM public.scarlett_api_runs WHERE run_id = $1
         ), inserted AS (
             INSERT INTO public.scarlett_api_run_changes
                 (org, project_id, run_id, base_commit, base_state, base_detail)
             SELECT org, project_id, run_id, $2, $3, $4 FROM target
             ON CONFLICT (org, project_id, run_id) DO NOTHING
             RETURNING run_id
         )
             UPDATE public.scarlett_api_run_changes c
             SET base_commit = $2, base_state = $3, base_detail = $4,
                 final_patch_cut = NULL, final_content_unavailable = NULL,
                 final_ignored_content_present = NULL, updated_at = now()
         FROM target t
         WHERE c.org = t.org AND c.project_id = t.project_id AND c.run_id = t.run_id
           AND c.base_state = 'pending'
           AND NOT EXISTS (SELECT 1 FROM inserted i WHERE i.run_id = c.run_id)",
    )
    .bind(run_id)
    .bind(sha)
    .bind(state.as_str())
    .bind(detail)
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

pub async fn record_final(
    pool: &PgPool,
    run_id: Uuid,
    capture: &FinalCapture,
) -> Result<(), sqlx::Error> {
    let mut transaction = pool.begin().await?;
    record_final_within(&mut transaction, run_id, capture).await?;
    transaction.commit().await?;
    Ok(())
}

pub async fn record_final_within(
    transaction: &mut Transaction<'_, Postgres>,
    run_id: Uuid,
    capture: &FinalCapture,
) -> Result<(), sqlx::Error> {
    let (sha, hash, state, detail, concluded, truncated, patch_cut, content_unavailable, ignored) =
        match capture {
            FinalCapture::Captured {
                sha,
                diff,
                concluded_at,
                truncated,
                patch_cut,
                content_unavailable,
                ignored_content_present,
            } => {
                valid_sha(sha)?;
                (
                    Some(sha.as_str()),
                    Some(diff.as_str()),
                    ChangeState::Captured,
                    None,
                    Some(*concluded_at),
                    *truncated,
                    Some(*patch_cut),
                    Some(*content_unavailable),
                    Some(*ignored_content_present),
                )
            }
            FinalCapture::Unavailable(detail) => (
                None,
                None,
                ChangeState::Unavailable,
                Some(valid_detail(detail)?),
                None,
                false,
                None,
                None,
                None,
            ),
        };
    sqlx::query(
        "WITH target AS (
             SELECT org, project_id, run_id FROM public.scarlett_api_runs WHERE run_id = $1
         ), inserted AS (
             INSERT INTO public.scarlett_api_run_changes
                 (org, project_id, run_id, final_sha, final_diff_hash, final_state,
                  final_detail, concluded_at, final_truncated, final_patch_cut,
                  final_content_unavailable, final_ignored_content_present)
             SELECT org, project_id, run_id, $2, $3, $4, $5, $6, $7, $8, $9, $10 FROM target
             ON CONFLICT (org, project_id, run_id) DO NOTHING
             RETURNING run_id
         )
         UPDATE public.scarlett_api_run_changes c
         SET final_sha = $2, final_diff_hash = $3, final_state = $4,
             final_detail = $5, concluded_at = $6, final_truncated = $7,
             final_patch_cut = $8, final_content_unavailable = $9,
             final_ignored_content_present = $10, updated_at = now()
         FROM target t
         WHERE c.org = t.org AND c.project_id = t.project_id AND c.run_id = t.run_id
           AND c.final_state = 'pending'
           AND NOT EXISTS (SELECT 1 FROM inserted i WHERE i.run_id = c.run_id)",
    )
    .bind(run_id)
    .bind(sha)
    .bind(hash)
    .bind(state.as_str())
    .bind(detail)
    .bind(concluded)
    .bind(truncated)
    .bind(patch_cut)
    .bind(content_unavailable)
    .bind(ignored)
    .execute(&mut **transaction)
    .await?;
    Ok(())
}
