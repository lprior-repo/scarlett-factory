use scarlett_core::contract_clauses::{ClauseContract, ContractState};
use sqlx::{PgPool, Row};
use thiserror::Error;

#[path = "contract_test_matrix.rs"]
mod test_matrix;
pub use test_matrix::validate_test_matrix;
pub(crate) use test_matrix::verify_matrix;
#[path = "contract_trace.rs"]
pub mod trace;
#[cfg(target_os = "linux")]
pub(crate) use test_matrix::passing_matrix;

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize, PartialEq)]
pub struct LockedContract {
    pub version: i32,
    pub clause: u32,
    pub hypothesis: String,
    pub draft: serde_json::Value,
}

pub async fn lock_for_dispatch(
    connection: &mut sqlx::PgConnection,
    org: &str,
    project: &str,
    card: &str,
    skill: Option<&str>,
) -> Result<Result<Option<LockedContract>, &'static str>, sqlx::Error> {
    let row: (String, serde_json::Value, Option<String>) = sqlx::query_as(
        "SELECT b.work_item_id, COALESCE(b.metadata, '{}'::jsonb), p.runner->>'skill'
           FROM factory_board_items b LEFT JOIN board_phases p ON p.org_id=b.org_id
             AND p.factory_project_id=b.factory_project_id AND p.board_key=b.board
             AND b.stages=jsonb_build_array(p.phase_key)
          WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.id::text=$3"
    ).bind(org).bind(project).bind(card).fetch_one(&mut *connection).await?;
    let (work_item, metadata, phase_skill) = row;
    if metadata["language"] != "rust"
        || !matches!(skill.or(phase_skill.as_deref()), Some("factory-build" | "factory-review" | "factory-rereview" | "factory-gitlab-review" | "factory-gitlab-rereview"))
    {
        return Ok(Ok(None));
    }
    let Some(clause) = metadata["clause"].as_u64().and_then(|n| u32::try_from(n).ok()).filter(|n| *n > 0) else {
        return Ok(Err("Rust bead requires a clause number"));
    };
    let Some(hypothesis) = metadata["hypothesis"].as_str().filter(|s| !s.trim().is_empty() && s.len() <= 4096) else {
        return Ok(Err("Rust bead requires a bounded hypothesis"));
    };
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("{org}:{project}:{work_item}")).execute(&mut *connection).await?;
    let storage: Option<(i32, serde_json::Value, serde_json::Value)> = sqlx::query_as(
        "SELECT c.version,c.clauses,s.draft FROM factory_clause_contracts c
          JOIN factory_contract_submissions s USING (org_id,factory_project_id,work_item_id,version)
          WHERE c.org_id=$1 AND c.factory_project_id=$2 AND c.work_item_id=$3
            AND c.state='accepted' AND s.decision='approved'"
    ).bind(org).bind(project).bind(&work_item).fetch_optional(&mut *connection).await?;
    let Some((version, clauses, draft)) = storage else {
        return Ok(Err("Rust bead requires an accepted contract containing its clause"));
    };
    if metadata["contractVersion"].as_i64() != Some(i64::from(version))
        || !matches!(metadata["flowItem"].as_str(), Some("feature" | "defect" | "risk" | "debt" | "improvement"))
        || !matches!(metadata["startTier"].as_str(), Some("cheap" | "mid" | "smart"))
        || draft["contract"]["version"].as_i64() != Some(i64::from(version))
        || draft["contract"]["clauses"] != clauses
        || !clauses.as_array().is_some_and(|entries| entries.iter().any(|entry| entry["number"].as_u64() == Some(u64::from(clause))))
    {
        return Ok(Err("Rust bead requires an accepted contract containing its clause"));
    }
    Ok(Ok(Some(LockedContract { version, clause, hypothesis: hypothesis.to_owned(), draft })))
}

pub(crate) async fn approved_test_changes(
    pool: &PgPool,
    access: &crate::artifacts::access::AuthorizedAccess,
    task: &str,
    generation: u64,
    worker: &str,
    repository: &str,
    base: &str,
) -> Result<(Vec<scarlett_core::contract_clauses::ApprovedTestChange>, Option<String>), sqlx::Error> {
    use scarlett_core::contract_clauses::{ApprovedTestChange, valid_test_changes};
    let scope = access.scope();
    let generation = i64::try_from(generation)
        .map_err(|_| sqlx::Error::Protocol("Invalid verification lease generation".into()))?;
    type LeaseContract = (String, Option<String>, bool, Option<sqlx::types::Json<Vec<ApprovedTestChange>>>, Option<String>);
    let row: Option<LeaseContract> = sqlx::query_as(
        "SELECT p.factory_project_id, t.metadata->>'factoryProjectRepositoryId',
                r.locked_contract IS NOT NULL, c.approved_test_changes, s.draft->>'acceptance_test'
           FROM factory_pending_starts p
           JOIN factory_run_bindings r ON r.id::text=p.binding_id
             AND r.org_id=p.org_id AND r.factory_project_id=p.factory_project_id
           JOIN scarlett_threads t ON t.id=r.thread_id AND t.\"resourceId\"=r.resource_id
           JOIN factory_board_items b ON b.id::text=r.work_item_id
             AND b.org_id=r.org_id AND b.factory_project_id=r.factory_project_id
           LEFT JOIN factory_contract_submissions s ON s.org_id=b.org_id
             AND s.factory_project_id=b.factory_project_id AND s.work_item_id=b.work_item_id
             AND to_jsonb(s.version)=r.locked_contract->'version'
             AND s.decision='approved' AND s.draft=r.locked_contract->'draft'
           LEFT JOIN factory_clause_contracts c ON c.org_id=s.org_id
             AND c.factory_project_id=s.factory_project_id AND c.work_item_id=s.work_item_id
             AND c.version=s.version AND c.state='accepted'
          WHERE p.id::text=$1 AND p.claim_generation=$2 AND p.org_id=$3 AND p.lease_owner=$4
            AND p.verification_repository=$5 AND p.verification_base=$6
            AND p.lease_expires_at>clock_timestamp() AND p.status='leased'
            AND r.role='work' AND r.status='active'"
    ).bind(task).bind(generation).bind(scope.tenant()).bind(worker).bind(repository).bind(base)
        .fetch_optional(pool).await?;
    let Some((_, _, locked, changes, acceptance)) = row.filter(|(project, link, _, _, _)| {
        scope.resource() == crate::run_start::checkout::artifact_resource(project, link.as_deref().filter(|id| !id.is_empty()))
    }) else {
        return Err(sqlx::Error::Protocol("Verification request does not match the active scoped lease".into()));
    };
    match (locked, changes, acceptance) {
        (false, None, None) => Ok((Vec::new(), None)),
        (true, Some(changes), Some(source)) if valid_test_changes(&changes.0)
            && !source.trim().is_empty() && source.len() <= crate::artifacts::MAX_ARTIFACT_BYTES => {
            Ok((changes.0, Some(source)))
        }
        _ => Err(sqlx::Error::Protocol("Invalid or superseded locked test exemptions".into())),
    }
}

#[derive(Debug, Error)]
pub enum ContractStoreError {
    #[error("invalid contract: {0}")]
    Invalid(&'static str),
    #[error("contract does not exist or is not in the required state")]
    Conflict,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Serialization(#[from] serde_json::Error),
}


pub async fn active_run_contract(
    pool: &PgPool, binding: &str,
) -> Result<Option<LockedContract>, sqlx::Error> {
    let result: Option<sqlx::types::Json<LockedContract>> = sqlx::query_scalar(
        "SELECT locked_contract FROM factory_run_bindings WHERE id::text=$1 AND status='active'"
    ).bind(binding).fetch_optional(pool).await?.flatten();
    Ok(result.map(|value| value.0))
}

pub(crate) async fn task_contract(
    pool: &PgPool, org: &str, project: &str, task: &str, generation: u64,
) -> Result<Option<LockedContract>, sqlx::Error> {
    let generation = i64::try_from(generation).map_err(|_| sqlx::Error::Protocol("Invalid kickoff generation".into()))?;
    let result: Option<(Option<sqlx::types::Json<LockedContract>>, bool)> = sqlx::query_as(
        "SELECT r.locked_contract, EXISTS (SELECT 1 FROM factory_board_items b
           JOIN factory_clause_contracts c ON c.org_id=b.org_id AND c.factory_project_id=b.factory_project_id AND c.work_item_id=b.work_item_id
           JOIN factory_contract_submissions s ON s.org_id=c.org_id AND s.factory_project_id=c.factory_project_id
             AND s.work_item_id=c.work_item_id AND s.version=c.version AND s.decision='approved'
             AND s.draft=r.locked_contract->'draft' AND c.clauses=s.draft#>'{contract,clauses}'
          WHERE b.id::text=r.work_item_id AND b.org_id=r.org_id AND b.factory_project_id=r.factory_project_id
            AND c.state='accepted' AND to_jsonb(c.version)=r.locked_contract->'version')
          FROM factory_pending_starts p JOIN factory_run_bindings r ON r.id::text=p.binding_id
            AND r.org_id=p.org_id AND r.factory_project_id=p.factory_project_id
          WHERE p.org_id=$1 AND p.factory_project_id=$2 AND p.id::text=$3 AND p.claim_generation=$4"
    ).bind(org).bind(project).bind(task).bind(generation).fetch_optional(pool).await?;
    match result {
        Some((Some(value), true)) => Ok(Some(value.0)),
        Some((Some(_), false)) => Err(sqlx::Error::Protocol("Locked verification contract has been superseded".into())),
        _ => Ok(None),
    }
}

pub struct ContractScope<'a> {
    pub org_id: &'a str,
    pub project_id: &'a str,
    pub work_item_id: &'a str,
}


pub async fn load(pool: &PgPool, scope: &ContractScope<'_>, version: u32) -> Result<Option<ClauseContract>, ContractStoreError> {
    let version = i32::try_from(version).map_err(|_| ContractStoreError::Invalid("version is too large"))?;
    let row = sqlx::query("SELECT state, clauses FROM factory_clause_contracts WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3 AND version=$4")
        .bind(scope.org_id).bind(scope.project_id).bind(scope.work_item_id).bind(version).fetch_optional(pool).await?;
    let Some(row) = row else { return Ok(None) };
    let state: String = row.try_get("state")?;
    let state = match state.as_str() { "draft" => ContractState::Draft, "accepted" => ContractState::Accepted, "superseded" => ContractState::Superseded, _ => return Err(ContractStoreError::Invalid("unknown contract state")) };
    let contract = ClauseContract { version: u32::try_from(version).map_err(|_| ContractStoreError::Invalid("invalid stored version"))?, state, clauses: serde_json::from_value(row.try_get("clauses")?)? };
    contract.validate().map_err(ContractStoreError::Invalid)?;
    Ok(Some(contract))
}

