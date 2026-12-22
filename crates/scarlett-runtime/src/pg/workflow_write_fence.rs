use sqlx::{Postgres, Transaction};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunWriteFence<'a> {
    pub run_id: &'a str,
    pub generation: i64,
    pub owner_id: &'a str,
}

#[derive(Debug, Error)]
pub enum WorkflowWriteFenceError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(
        "Rejected {operation} for run {run_id}: generation {generation} held by {owner_id} is no longer the run's current claim."
    )]
    Conflict {
        run_id: String,
        generation: i64,
        owner_id: String,
        operation: &'static str,
    },
}

const WORKFLOW_RUN_CLAIMS: &str = "public.scarlett_workflow_run_owners";

pub(crate) async fn assert_write_fence(
    tx: &mut Transaction<'_, Postgres>,
    target_run_id: &str,
    fence: RunWriteFence<'_>,
    operation: &'static str,
) -> Result<(), WorkflowWriteFenceError> {
    if fence.run_id != target_run_id {
        return Err(WorkflowWriteFenceError::Conflict {
            run_id: target_run_id.to_owned(),
            generation: fence.generation,
            owner_id: fence.owner_id.to_owned(),
            operation,
        });
    }
    assert_claim_fence(tx, WORKFLOW_RUN_CLAIMS, fence, operation).await
}

pub(crate) async fn assert_claim_fence(
    tx: &mut Transaction<'_, Postgres>,
    claims_table: &str,
    fence: RunWriteFence<'_>,
    operation: &'static str,
) -> Result<(), WorkflowWriteFenceError> {
    let sql = format!(
        r#"SELECT generation = $2 AND "ownerId" = $3
           FROM {claims_table} WHERE "runId" = $1 FOR SHARE"#
    );
    let accepted: Option<bool> = sqlx::query_scalar(&sql)
        .bind(fence.run_id)
        .bind(fence.generation)
        .bind(fence.owner_id)
        .fetch_optional(&mut **tx)
        .await?;
    if accepted == Some(true) {
        return Ok(());
    }
    Err(WorkflowWriteFenceError::Conflict {
        run_id: fence.run_id.to_owned(),
        generation: fence.generation,
        owner_id: fence.owner_id.to_owned(),
        operation,
    })
}
