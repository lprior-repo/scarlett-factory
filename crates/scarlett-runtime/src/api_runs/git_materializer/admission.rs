use sqlx::{Postgres, Transaction};

use super::super::definitions::{CreatedRun, PreparedRun, Principal, create_prepared_run_in};
use super::super::versions::ProjectScope;
use super::super::{Scope, ulid_to_uuid};
use super::MaterializeError;
use super::provenance::{PinnedProvenance, record_provenance_in};

#[derive(Debug, thiserror::Error)]
pub enum AdmissionError {
    #[error(transparent)]
    Materialize(#[from] MaterializeError),
    #[error(transparent)]
    Definition(#[from] super::super::definitions::DefinitionError),
    #[error("database: {0}")]
    Database(#[from] sqlx::Error),
}

pub async fn admit_prepared_in(
    transaction: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    project: &ProjectScope,
    prepared: PreparedRun,
    principal: Principal,
    provenance: &PinnedProvenance,
) -> Result<CreatedRun, AdmissionError> {
    let run_id = prepared.run_id();
    let uuid = ulid_to_uuid(run_id.0);
    if provenance.run_branch != super::run_branch(uuid) {
        return Err(MaterializeError::Invalid {
            field: "run branch",
            value: provenance.run_branch.clone(),
        }
        .into());
    }
    let created = create_prepared_run_in(transaction, project, prepared, principal).await?;
    record_provenance_in(transaction, scope, uuid, provenance).await?;
    Ok(created)
}
