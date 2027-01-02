use thiserror::Error;

use crate::pg::workflow_full_run::WorkflowFullRunError;

#[path = "workflow_snapshot_compat_detail.rs"]
mod detail;
pub use detail::{
    MAX_WORKFLOW_RUN_DETAIL_BYTES, WorkflowRunDetailError, WorkflowRunDetailRow,
    WorkflowRunDetailTime, read_v2_workflow_run_detail, read_v2_workflow_run_detail_in_tx,
    read_v2_workflow_run_detail_project, read_v2_workflow_run_detail_project_in_tx,
    read_v2_workflow_run_detail_scoped, read_v2_workflow_run_detail_scoped_in_tx,
    read_v2_workflow_run_detail_with_header_owner,
    read_v2_workflow_run_detail_with_header_owner_and_resource,
};

#[derive(Debug, Error)]
pub enum WorkflowSnapshotCompatError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    FullRun(#[from] WorkflowFullRunError),
}
