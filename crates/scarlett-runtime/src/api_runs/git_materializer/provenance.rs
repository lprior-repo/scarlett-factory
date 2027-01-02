use sqlx::{PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

use super::super::Scope;
use super::{MaterializeError, invalid, normalize_sha, run_branch, validate_ref, validate_sha};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkflowSourcePin {
    pub repository: String,
    pub base_branch: String,
    pub resolved_sha: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PinnedProvenance {
    pub repository: String,
    pub base_branch: String,
    pub base_commit: String,
    pub run_branch: String,
    pub workflow_source: Option<WorkflowSourcePin>,
}

impl PinnedProvenance {
    pub fn new(
        run_id: Uuid,
        repository: String,
        base_branch: String,
        base_commit: String,
        workflow_source: Option<WorkflowSourcePin>,
    ) -> Result<Self, MaterializeError> {
        validate_repository_url(&repository)?;
        validate_ref("base branch", &base_branch)?;
        validate_sha(&base_commit)?;
        let workflow_source = workflow_source
            .map(|source| -> Result<_, MaterializeError> {
                validate_repository_url(&source.repository)?;
                validate_ref("workflow source branch", &source.base_branch)?;
                validate_sha(&source.resolved_sha)?;
                Ok(WorkflowSourcePin {
                    repository: source.repository,
                    base_branch: source.base_branch,
                    resolved_sha: normalize_sha(&source.resolved_sha),
                })
            })
            .transpose()?;
        Ok(Self {
            repository,
            base_branch,
            base_commit: normalize_sha(&base_commit),
            run_branch: run_branch(run_id),
            workflow_source,
        })
    }
}

pub async fn record_provenance_in(
    transaction: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    run_id: Uuid,
    provenance: &PinnedProvenance,
) -> Result<(), MaterializeError> {
    if provenance.run_branch != run_branch(run_id) {
        return Err(invalid("run branch", &provenance.run_branch));
    }
    validate_repository_url(&provenance.repository)?;
    validate_ref("base branch", &provenance.base_branch)?;
    validate_sha(&provenance.base_commit)?;
    if let Some(source) = &provenance.workflow_source {
        validate_repository_url(&source.repository)?;
        validate_ref("workflow source branch", &source.base_branch)?;
        validate_sha(&source.resolved_sha)?;
    }
    let source = provenance.workflow_source.as_ref();
    sqlx::query(
        "INSERT INTO public.scarlett_api_run_provenance
             (org, project, run_id, repository, base_branch, base_commit, run_branch,
              workflow_source_repository, workflow_source_branch, workflow_source_resolved_sha)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(run_id)
    .bind(&provenance.repository)
    .bind(&provenance.base_branch)
    .bind(normalize_sha(&provenance.base_commit))
    .bind(&provenance.run_branch)
    .bind(source.map(|source| &source.repository))
    .bind(source.map(|source| &source.base_branch))
    .bind(source.map(|source| normalize_sha(&source.resolved_sha)))
    .execute(&mut **transaction)
    .await?;
    Ok(())
}

pub async fn get_provenance(
    pool: &PgPool,
    scope: &Scope,
    run_id: Uuid,
) -> Result<Option<PinnedProvenance>, MaterializeError> {
    let row = sqlx::query(
        "SELECT repository, base_branch, base_commit, run_branch,
                workflow_source_repository, workflow_source_branch, workflow_source_resolved_sha
         FROM public.scarlett_api_run_provenance
         WHERE org = $1 AND project = $2 AND run_id = $3",
    )
    .bind(scope.org())
    .bind(scope.project())
    .bind(run_id)
    .fetch_optional(pool)
    .await?;
    row.map(decode_provenance).transpose()
}

fn decode_provenance(row: sqlx::postgres::PgRow) -> Result<PinnedProvenance, MaterializeError> {
    let repository: String = row.try_get("repository")?;
    let base_branch: String = row.try_get("base_branch")?;
    let base_commit: String = row.try_get("base_commit")?;
    let stored_run_branch: String = row.try_get("run_branch")?;
    let source_repository: Option<String> = row.try_get("workflow_source_repository")?;
    let source_branch: Option<String> = row.try_get("workflow_source_branch")?;
    let source_sha: Option<String> = row.try_get("workflow_source_resolved_sha")?;
    let workflow_source = match (source_repository, source_branch, source_sha) {
        (Some(repository), Some(base_branch), Some(resolved_sha)) => Some(WorkflowSourcePin {
            repository,
            base_branch,
            resolved_sha,
        }),
        (None, None, None) => None,
        _ => {
            return Err(MaterializeError::Mapping(
                "incomplete workflow source pin".to_owned(),
            ));
        }
    };
    let provenance = PinnedProvenance {
        repository,
        base_branch,
        base_commit,
        run_branch: stored_run_branch,
        workflow_source,
    };
    validate_repository_url(&provenance.repository)?;
    validate_ref("base branch", &provenance.base_branch)?;
    validate_sha(&provenance.base_commit)?;
    if let Some(source) = &provenance.workflow_source {
        validate_repository_url(&source.repository)?;
        validate_ref("workflow source branch", &source.base_branch)?;
        validate_sha(&source.resolved_sha)?;
    }
    Ok(provenance)
}

pub(crate) fn validate_repository_url(value: &str) -> Result<(), MaterializeError> {
    let url = url::Url::parse(value).map_err(|_| invalid("repository URL", value))?;
    let valid = url.as_str() == value
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && url.host_str().is_some()
        && (url.scheme() == "https"
            || (url.scheme() == "http"
                && url.host_str() == Some("127.0.0.1")
                && url.port().is_some()));
    if valid {
        Ok(())
    } else {
        Err(invalid("repository URL", value))
    }
}
