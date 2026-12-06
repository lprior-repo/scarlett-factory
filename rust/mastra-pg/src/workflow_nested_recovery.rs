//! Parent-aware terminal recovery for stored nested workflow runs.

use std::{collections::HashMap, sync::Arc};

use mastra_contracts::workflow_recovery::{
    NestedRunRecoveryAction, nested_run_parent_of, nested_run_recovery_action, nested_run_status_of,
};
use serde_json::{Map, Value};
use sqlx::PgPool;
use thiserror::Error;

use crate::{
    WorkflowStorageVersion,
    workflow_execution_lease::{LeasedWorkflowRun, WorkflowLeaseRequest, with_workflow_run_lease},
    workflow_header_status::{WorkflowHeaderStatusError, load_workflow_run_status},
    workflow_owner_leases::WorkflowOwnerLeaseError,
    workflow_state_compat::{UpdateWorkflowState, WorkflowStateCompatError, update_workflow_state},
};

pub struct NestedRunCandidate {
    pub workflow_name: String,
    pub run_id: String,
    pub snapshot: Value,
}

#[derive(Debug, PartialEq, Eq)]
pub enum NestedRunRecoveryOutcome {
    Restart,
    Skip,
    Cancelled,
    LiveDriver,
    StatusChangedOrMissing,
}

#[derive(Debug, Error)]
pub enum NestedRunRecoveryError {
    #[error(transparent)]
    ParentStatus(Arc<WorkflowHeaderStatusError>),
    #[error(transparent)]
    StateUpdate(#[from] WorkflowStateCompatError),
    #[error(transparent)]
    Lease(#[from] WorkflowOwnerLeaseError),
}

type ParentDecision = Result<NestedRunRecoveryAction, Arc<WorkflowHeaderStatusError>>;
type ParentDecisions = HashMap<String, HashMap<String, ParentDecision>>;

/// Recover listed children in order, returning one result per candidate. Restart and skip
/// leave storage unchanged. A failed lookup is shared by siblings, not retried or treated
/// as a missing parent, and never prevents recovery of an unrelated child.
/// Both parent status and child writes use the adapter's `public` schema.
pub async fn recover_nested_runs(
    pool: &PgPool,
    storage_version: Option<WorkflowStorageVersion>,
    owner_id: &str,
    candidates: &[NestedRunCandidate],
) -> Vec<Result<NestedRunRecoveryOutcome, NestedRunRecoveryError>> {
    let mut decisions = ParentDecisions::new();
    let mut results = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        results.push(
            recover_candidate(pool, storage_version, owner_id, candidate, &mut decisions).await,
        );
    }
    results
}

async fn recover_candidate(
    pool: &PgPool,
    storage_version: Option<WorkflowStorageVersion>,
    owner_id: &str,
    candidate: &NestedRunCandidate,
    decisions: &mut ParentDecisions,
) -> Result<NestedRunRecoveryOutcome, NestedRunRecoveryError> {
    let Some(parent) = nested_run_parent_of(&candidate.snapshot) else {
        return Ok(NestedRunRecoveryOutcome::Restart);
    };
    let action = parent_decision(pool, &parent.workflow_name, &parent.run_id, decisions)
        .await
        .map_err(NestedRunRecoveryError::ParentStatus)?;
    match action {
        NestedRunRecoveryAction::Restart => Ok(NestedRunRecoveryOutcome::Restart),
        NestedRunRecoveryAction::Skip => Ok(NestedRunRecoveryOutcome::Skip),
        NestedRunRecoveryAction::Cancel => {
            cancel_candidate(pool, storage_version, owner_id, candidate).await
        }
    }
}

async fn parent_decision(
    pool: &PgPool,
    workflow_name: &str,
    run_id: &str,
    decisions: &mut ParentDecisions,
) -> ParentDecision {
    if let Some(decision) = decisions
        .get(workflow_name)
        .and_then(|runs| runs.get(run_id))
    {
        return decision.clone();
    }
    let decision = load_workflow_run_status(pool, workflow_name, run_id)
        .await
        .map(|status| nested_run_recovery_action(status.map(Value::String).as_ref()))
        .map_err(Arc::new);
    decisions
        .entry(workflow_name.to_owned())
        .or_default()
        .insert(run_id.to_owned(), decision.clone());
    decision
}

async fn cancel_candidate(
    pool: &PgPool,
    storage_version: Option<WorkflowStorageVersion>,
    owner_id: &str,
    candidate: &NestedRunCandidate,
) -> Result<NestedRunRecoveryOutcome, NestedRunRecoveryError> {
    let listed_status = nested_run_status_of(&candidate.snapshot)
        .and_then(Value::as_str)
        .map(str::to_owned);
    let expected_status = listed_status.as_ref().map(std::slice::from_ref);
    let patch = Map::from_iter([("status".to_owned(), Value::String("canceled".to_owned()))]);
    let operation = with_workflow_run_lease(
        pool,
        WorkflowLeaseRequest {
            run_id: &candidate.run_id,
            owner_id,
            lease_ttl_ms: None,
            force: false,
            back_off: false,
        },
        async |fence| {
            update_workflow_state(
                pool,
                "public",
                UpdateWorkflowState {
                    workflow_name: &candidate.workflow_name,
                    run_id: &candidate.run_id,
                    patch: &patch,
                    expected_status,
                    storage_version,
                },
                Some(fence),
            )
            .await
        },
    )
    .await?;
    Ok(match operation {
        LeasedWorkflowRun::Contended(_) => NestedRunRecoveryOutcome::LiveDriver,
        LeasedWorkflowRun::Settled(result) => {
            if result?.is_some() {
                NestedRunRecoveryOutcome::Cancelled
            } else {
                NestedRunRecoveryOutcome::StatusChangedOrMissing
            }
        }
    })
}
