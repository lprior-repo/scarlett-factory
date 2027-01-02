use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedLineage {
    pub repository: String,
    pub base_branch: String,
    pub base_commit: String,
    pub run_branch: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FinalLineage {
    pub final_sha: String,
    pub final_diff_hash: String,
    pub final_state: String,
    pub final_truncated: bool,
    pub concluded_at: jiff::Timestamp,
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
    #[error(
        "final diff blob {hash} is not owned by API run {run_id} in its organization and project"
    )]
    DiffNotOwned { run_id: Uuid, hash: String },
    #[error("run lineage has invalid {field}")]
    InvalidLineage { field: &'static str },
    #[error("run {run_id} has no verified base lineage")]
    BaseLineageMissing { run_id: Uuid },
    #[error("run {run_id} already has a different verified base lineage")]
    ConflictingBase { run_id: Uuid },
}

fn require(value: &str, field: &'static str) -> Result<(), LineageError> {
    if value.trim().is_empty() {
        Err(LineageError::InvalidLineage { field })
    } else {
        Ok(())
    }
}

fn require_diff_hash(value: &str) -> Result<(), LineageError> {
    if value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(LineageError::InvalidLineage {
            field: "final diff hash",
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
    require(&lineage.repository, "repository")?;
    require(&lineage.base_branch, "base branch")?;
    require(&lineage.base_commit, "base commit")?;
    require(&lineage.run_branch, "run branch")?;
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

pub async fn record_final(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    org_id: &str,
    project_id: &str,
    run_id: Uuid,
    final_metadata: &FinalLineage,
) -> Result<(), LineageError> {
    require(&final_metadata.final_sha, "final SHA")?;
    require_diff_hash(&final_metadata.final_diff_hash)?;
    require(&final_metadata.final_state, "final state")?;
    require_run(transaction, org_id, project_id, run_id).await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 130))")
        .bind(run_id.to_string())
        .execute(&mut **transaction)
        .await?;
    let owned: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM public.scarlett_api_blob_owners
         WHERE org = $1 AND project_id = $2 AND run_id = $3 AND hash = $4)",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(run_id)
    .bind(&final_metadata.final_diff_hash)
    .fetch_one(&mut **transaction)
    .await?;
    if !owned {
        return Err(LineageError::DiffNotOwned {
            run_id,
            hash: final_metadata.final_diff_hash.clone(),
        });
    }
    let updated = sqlx::query(
        "UPDATE public.scarlett_api_run_lineage SET
         final_sha=$4,final_diff_hash=$5,final_state=$6,final_truncated=$7,
         concluded_at=to_timestamp($8/1000.0)
         WHERE org_id=$1 AND project_id=$2 AND run_id=$3",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(run_id)
    .bind(&final_metadata.final_sha)
    .bind(&final_metadata.final_diff_hash)
    .bind(&final_metadata.final_state)
    .bind(final_metadata.final_truncated)
    .bind(final_metadata.concluded_at.as_millisecond())
    .execute(&mut **transaction)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(LineageError::BaseLineageMissing { run_id });
    }
    Ok(())
}
