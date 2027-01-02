use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedLineage {
    pub repository: String,
    pub base_branch: String,
    pub base_commit: String,
    pub run_branch: String,
}

#[derive(Debug, thiserror::Error)]
pub enum LineageError {
    #[error("database failed while recording run lineage: {0}")]
    Database(#[from] sqlx::Error),
    #[error("API run {run_id} does not exist in organization {org_id} and project {project_id}")]
    RunNotFound {
        run_id: Uuid,
        org_id: String,
        project_id: String,
    },
    #[error("run lineage has invalid {field}")]
    InvalidLineage { field: &'static str },
    #[error("run {run_id} already has a different verified base lineage")]
    ConflictingBase { run_id: Uuid },
}

fn require(value: &str, field: &'static str, max_len: usize) -> Result<(), LineageError> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > max_len {
        Err(LineageError::InvalidLineage { field })
    } else {
        Ok(())
    }
}

fn require_base_commit(value: &str) -> Result<(), LineageError> {
    if (4..=128).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(LineageError::InvalidLineage {
            field: "base commit",
        })
    }
}

#[cfg(test)]
#[path = "run_lineage-tests.rs"]
mod tests;

async fn require_run(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    org_id: &str,
    project_id: &str,
    run_id: Uuid,
) -> Result<(), LineageError> {
    let present: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM public.scarlett_api_runs
         WHERE org = $1 AND project_id = $2 AND run_id = $3)",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(run_id)
    .fetch_one(&mut **transaction)
    .await?;
    if present {
        Ok(())
    } else {
        Err(LineageError::RunNotFound {
            run_id,
            org_id: org_id.to_owned(),
            project_id: project_id.to_owned(),
        })
    }
}

pub async fn record_base(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    org_id: &str,
    project_id: &str,
    run_id: Uuid,
    lineage: &VerifiedLineage,
) -> Result<(), LineageError> {
    require(&lineage.repository, "repository", 2048)?;
    require(&lineage.base_branch, "base branch", 255)?;
    require_base_commit(&lineage.base_commit)?;
    require(&lineage.run_branch, "run branch", 255)?;
    require_run(transaction, org_id, project_id, run_id).await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 130))")
        .bind(run_id.to_string())
        .execute(&mut **transaction)
        .await?;
    let existing = sqlx::query_as::<_, BaseRow>(
        "SELECT repository,base_branch,base_commit,run_branch
         FROM public.scarlett_api_run_lineage
         WHERE org_id=$1 AND project_id=$2 AND run_id=$3
         FOR UPDATE",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(run_id)
    .fetch_optional(&mut **transaction)
    .await?;
    match existing {
        Some(row) => {
            if row.matches(lineage) {
                Ok(())
            } else {
                Err(LineageError::ConflictingBase { run_id })
            }
        }
        None => {
            sqlx::query(
                "INSERT INTO public.scarlett_api_run_lineage
                 (org_id,project_id,run_id,repository,base_branch,base_commit,run_branch)
                 VALUES ($1,$2,$3,$4,$5,$6,$7)",
            )
            .bind(org_id)
            .bind(project_id)
            .bind(run_id)
            .bind(&lineage.repository)
            .bind(&lineage.base_branch)
            .bind(&lineage.base_commit)
            .bind(&lineage.run_branch)
            .execute(&mut **transaction)
            .await?;
            Ok(())
        }
    }
}

#[derive(sqlx::FromRow)]
struct BaseRow {
    repository: String,
    base_branch: String,
    base_commit: String,
    run_branch: String,
}

impl BaseRow {
    fn matches(&self, lineage: &VerifiedLineage) -> bool {
        self.repository == lineage.repository
            && self.base_branch == lineage.base_branch
            && self.base_commit == lineage.base_commit
            && self.run_branch == lineage.run_branch
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestLineage {
    pub lineage: VerifiedLineage,
    pub final_sha: String,
    pub diff: Vec<u8>,
    pub final_state: String,
    pub final_truncated: bool,
    pub concluded_at: chrono::DateTime<chrono::Utc>,
}

pub async fn pull_request_lineage(
    pool: &sqlx::PgPool,
    org_id: &str,
    project_id: &str,
    run_id: Uuid,
) -> Result<Option<PullRequestLineage>, LineageError> {
    let row = sqlx::query_as::<_, ProjectionRow>(
        "SELECT l.repository, l.base_branch, l.base_commit, l.run_branch,
                c.final_sha, c.final_state, c.final_truncated,
                c.concluded_at, b.content
         FROM public.scarlett_api_run_lineage l
         JOIN public.scarlett_api_run_changes c
           ON c.org = l.org_id AND c.project_id = l.project_id AND c.run_id = l.run_id
         JOIN public.scarlett_api_blob_owners o
           ON o.org = l.org_id AND o.project_id = l.project_id
          AND o.run_id = l.run_id AND o.hash = c.final_diff_hash
         JOIN public.scarlett_api_blobs b ON b.hash = c.final_diff_hash
         WHERE l.org_id = $1 AND l.project_id = $2 AND l.run_id = $3
           AND c.final_state = 'captured'
           AND c.final_sha IS NOT NULL AND c.final_diff_hash IS NOT NULL
           AND c.concluded_at IS NOT NULL",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(run_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(PullRequestLineage::from))
}

#[derive(sqlx::FromRow)]
struct ProjectionRow {
    repository: String,
    base_branch: String,
    base_commit: String,
    run_branch: String,
    final_sha: String,
    final_state: String,
    final_truncated: bool,
    concluded_at: chrono::DateTime<chrono::Utc>,
    content: Vec<u8>,
}

impl From<ProjectionRow> for PullRequestLineage {
    fn from(row: ProjectionRow) -> Self {
        Self {
            lineage: VerifiedLineage {
                repository: row.repository,
                base_branch: row.base_branch,
                base_commit: row.base_commit,
                run_branch: row.run_branch,
            },
            final_sha: row.final_sha,
            diff: row.content,
            final_state: row.final_state,
            final_truncated: row.final_truncated,
            concluded_at: row.concluded_at,
        }
    }
}
