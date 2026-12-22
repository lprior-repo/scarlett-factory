use serde_json::Value;
use sqlx::{Postgres, Transaction};
use thiserror::Error;

use crate::pg::workflow_full_run::{WorkflowFullRunError, load_materialized_snapshot};

#[path = "workflow_snapshot_compat_detail.rs"]
mod detail;
pub use detail::{
    MAX_WORKFLOW_RUN_DETAIL_BYTES, WorkflowRunDetailError, WorkflowRunDetailRow,
    WorkflowRunDetailTime, read_v2_workflow_run_detail, read_v2_workflow_run_detail_in_tx,
    read_v2_workflow_run_detail_with_header_owner,
    read_v2_workflow_run_detail_scoped, read_v2_workflow_run_detail_scoped_in_tx,
};

#[derive(Debug, Error)]
pub enum WorkflowSnapshotCompatError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    FullRun(#[from] WorkflowFullRunError),
}

pub(crate) async fn load_v2_snapshot_in_transaction(
    tx: &mut Transaction<'_, Postgres>,
    workflow_name: &str,
    run_id: &str,
) -> Result<Option<Value>, WorkflowSnapshotCompatError> {
    Ok(load_materialized_snapshot(tx, workflow_name, run_id, None).await?)
}
