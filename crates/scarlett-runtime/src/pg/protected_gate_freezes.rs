//! Protected-core gate freeze storage (18.6.4). Additive and idempotent:
//! one frozen gate per (org, project, work_item, version), written at
//! contract creation inside the same transaction as the contract insert.
//! Reads are fail-closed: a missing frozen gate rejects the merge.

use scarlett_core::protected_core::{FrozenGate, OwnerSignoff};
use sqlx::{PgPool, Row};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum FreezeStoreError {
    #[error("database: {0}")]
    Db(#[from] sqlx::Error),
    #[error("protected core: {0}")]
    Gate(#[from] scarlett_core::protected_core::FreezeError),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrozenGateRow {
    pub gate_digest: String,
    pub gate_config: serde_json::Value,
    pub protected_paths: Vec<String>,
    pub signoff_principal: String,
}

impl FrozenGateRow {
    pub fn into_frozen(self) -> FrozenGate {
        FrozenGate {
            gate_digest: self.gate_digest,
            gate_config: self.gate_config,
            protected_paths: self.protected_paths,
            signoff_principal: self.signoff_principal,
        }
    }
}

/// Freeze the gate config for a contract version inside the caller's
/// transaction. Returns the frozen gate, or the freeze error.
pub async fn freeze_for_contract(
    tx: &mut sqlx::PgConnection,
    org: &str,
    project: &str,
    work_item: &str,
    version: i32,
    gate_config: &serde_json::Value,
    signoff: Option<&OwnerSignoff>,
) -> Result<FrozenGate, FreezeStoreError> {
    let frozen = scarlett_core::protected_core::freeze(gate_config, signoff)?;
    sqlx::query(
        "INSERT INTO factory_protected_gate_freezes \
           (org_id, factory_project_id, work_item_id, version, gate_digest, gate_config, protected_paths, signoff_principal) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
         ON CONFLICT (org_id, factory_project_id, work_item_id, version) DO NOTHING",
    )
    .bind(org)
    .bind(project)
    .bind(work_item)
    .bind(version)
    .bind(&frozen.gate_digest)
    .bind(&frozen.gate_config)
    .bind(&frozen.protected_paths)
    .bind(&frozen.signoff_principal)
    .execute(&mut *tx)
    .await?;
    Ok(frozen)
}

pub async fn load_frozen_gate(
    pool: &PgPool,
    org: &str,
    project: &str,
    work_item: &str,
    version: i32,
) -> Result<Option<FrozenGate>, sqlx::Error> {
    let row = sqlx::query_as(
        "SELECT gate_digest, gate_config, protected_paths, signoff_principal \
           FROM factory_protected_gate_freezes \
          WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3 AND version=$4",
    )
    .bind(org)
    .bind(project)
    .bind(work_item)
    .bind(version)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(gate_digest, gate_config, protected_paths, signoff_principal)| FrozenGate {
        gate_digest,
        gate_config,
        protected_paths,
        signoff_principal,
    }))
}

pub async fn load_latest_frozen_gate(
    pool: &PgPool,
    org: &str,
    project: &str,
) -> Result<Option<FrozenGate>, sqlx::Error> {
    let row = sqlx::query_as(
        "SELECT gate_digest, gate_config, protected_paths, signoff_principal \
           FROM factory_protected_gate_freezes \
          WHERE org_id=$1 AND factory_project_id=$2 \
          ORDER BY version DESC LIMIT 1",
    )
    .bind(org)
    .bind(project)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(gate_digest, gate_config, protected_paths, signoff_principal)| FrozenGate {
        gate_digest,
        gate_config,
        protected_paths,
        signoff_principal,
    }))
}
