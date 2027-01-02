use scarlett_core::contract_clauses::{ClauseContract, ContractState};
use sqlx::{PgPool, Row};
use thiserror::Error;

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

pub struct ContractScope<'a> {
    pub org_id: &'a str,
    pub project_id: &'a str,
    pub work_item_id: &'a str,
}

pub async fn insert_draft(pool: &PgPool, scope: &ContractScope<'_>, contract: &ClauseContract) -> Result<(), ContractStoreError> {
    contract.validate().map_err(ContractStoreError::Invalid)?;
    if contract.state != ContractState::Draft { return Err(ContractStoreError::Conflict); }
    let version = i32::try_from(contract.version).map_err(|_| ContractStoreError::Invalid("version is too large"))?;
    let clauses = serde_json::to_value(&contract.clauses)?;
    let inserted = sqlx::query("INSERT INTO factory_clause_contracts (org_id, factory_project_id, work_item_id, version, state, clauses) SELECT $1, $2, $3, $4, 'draft', $5 WHERE EXISTS (SELECT 1 FROM factory_board_items WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3)")
        .bind(scope.org_id).bind(scope.project_id).bind(scope.work_item_id).bind(version).bind(clauses).execute(pool).await?;
    if inserted.rows_affected() != 1 { return Err(ContractStoreError::Conflict); }
    Ok(())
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

pub async fn accept(pool: &PgPool, scope: &ContractScope<'_>, version: u32) -> Result<(), ContractStoreError> {
    let contract = load(pool, scope, version).await?.ok_or(ContractStoreError::Conflict)?;
    if contract.state != ContractState::Draft { return Err(ContractStoreError::Conflict); }
    let version = i32::try_from(version).map_err(|_| ContractStoreError::Invalid("version is too large"))?;
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("{}:{}:{}", scope.org_id, scope.project_id, scope.work_item_id)).execute(&mut *tx).await?;
    let draft = sqlx::query("SELECT 1 FROM factory_clause_contracts WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3 AND version=$4 AND state='draft' FOR UPDATE")
        .bind(scope.org_id).bind(scope.project_id).bind(scope.work_item_id).bind(version).fetch_optional(&mut *tx).await?;
    if draft.is_none() { return Err(ContractStoreError::Conflict); }
    let newer = sqlx::query("SELECT 1 FROM factory_clause_contracts WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3 AND state IN ('accepted', 'superseded') AND version >= $4 LIMIT 1")
        .bind(scope.org_id).bind(scope.project_id).bind(scope.work_item_id).bind(version).fetch_optional(&mut *tx).await?;
    if newer.is_some() { return Err(ContractStoreError::Conflict); }
    sqlx::query("UPDATE factory_clause_contracts SET state='superseded' WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3 AND state='accepted'")
        .bind(scope.org_id).bind(scope.project_id).bind(scope.work_item_id).execute(&mut *tx).await?;
    sqlx::query("UPDATE factory_clause_contracts SET state='accepted' WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3 AND version=$4 AND state='draft'")
        .bind(scope.org_id).bind(scope.project_id).bind(scope.work_item_id).bind(version).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}
