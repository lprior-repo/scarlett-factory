use std::num::NonZeroU32;
use std::time::Duration;

use mastra_pg::workflow_history_import::{
    WorkflowHistoryImportError, WorkflowHistoryImportPage, import_workflow_history_v1_page,
};
use sqlx::PgPool;
use thiserror::Error;
use tokio::time::Instant;

const PAGE_SIZE: NonZeroU32 = NonZeroU32::MIN.saturating_add(7);
const MAX_PAGES: u32 = 64;
const WALL_BUDGET: Duration = Duration::from_secs(45);
const RETRY_DELAYS: [Duration; 2] = [Duration::from_millis(50), Duration::from_millis(150)];

#[derive(Debug, Error)]
pub(super) enum BootImportError {
    #[error(
        "workflow history import blocked after confirming retirement of {retired} row(s): {source}"
    )]
    Page {
        retired: u64,
        #[source]
        source: WorkflowHistoryImportError,
    },
    #[error(
        "workflow history import exceeded its startup deadline after confirming retirement of {retired} row(s); restart to recheck the source"
    )]
    Deadline { retired: u64 },
    #[error(
        "workflow history import exhausted its startup page budget after retiring {retired} row(s); restart to continue from the remaining source"
    )]
    PageBudget { retired: u64 },
}

pub(super) async fn complete(pool: &PgPool) -> Result<u64, BootImportError> {
    drain(
        |limit| import_workflow_history_v1_page(pool, limit),
        WALL_BUDGET,
    )
    .await
}

async fn drain(
    mut import_page: impl AsyncFnMut(
        NonZeroU32,
    )
        -> Result<WorkflowHistoryImportPage, WorkflowHistoryImportError>,
    wall_budget: Duration,
) -> Result<u64, BootImportError> {
    let deadline = Instant::now() + wall_budget;
    let mut retired = 0;
    // Bias toward the page drain so a fully committed import is never overridden by
    // the deadline arm when both become ready at the same instant; the redundant
    // post-completion deadline check is dropped so `Complete` always opens the gate.
    let outcome = tokio::select! {
        biased;
        result = drain_pages(&mut import_page, &mut retired, deadline) => result,
        () = tokio::time::sleep_until(deadline) => Err(BootImportError::Deadline { retired }),
    };
    outcome?;
    Ok(retired)
}

async fn drain_pages(
    import_page: &mut impl AsyncFnMut(
        NonZeroU32,
    )
        -> Result<WorkflowHistoryImportPage, WorkflowHistoryImportError>,
    retired: &mut u64,
    deadline: Instant,
) -> Result<(), BootImportError> {
    for _ in 0..MAX_PAGES {
        let page = next_page(import_page, *retired, deadline).await?;
        match page {
            WorkflowHistoryImportPage::Complete => return Ok(()),
            WorkflowHistoryImportPage::Progress { retired: count } => {
                *retired += u64::from(count.get());
            }
        }
    }
    Err(BootImportError::PageBudget { retired: *retired })
}

async fn next_page(
    import_page: &mut impl AsyncFnMut(
        NonZeroU32,
    )
        -> Result<WorkflowHistoryImportPage, WorkflowHistoryImportError>,
    retired: u64,
    deadline: Instant,
) -> Result<WorkflowHistoryImportPage, BootImportError> {
    for delay in RETRY_DELAYS {
        match attempt_page(import_page, retired, deadline).await {
            Err(BootImportError::Page { source, .. }) if retryable(&source) => {
                tokio::time::sleep(delay).await;
            }
            outcome => return outcome,
        }
    }
    attempt_page(import_page, retired, deadline).await
}

async fn attempt_page(
    import_page: &mut impl AsyncFnMut(
        NonZeroU32,
    )
        -> Result<WorkflowHistoryImportPage, WorkflowHistoryImportError>,
    retired: u64,
    deadline: Instant,
) -> Result<WorkflowHistoryImportPage, BootImportError> {
    if Instant::now() >= deadline {
        return Err(BootImportError::Deadline { retired });
    }
    import_page(PAGE_SIZE)
        .await
        .map_err(|source| BootImportError::Page { retired, source })
}

fn retryable(error: &WorkflowHistoryImportError) -> bool {
    matches!(
        error,
        WorkflowHistoryImportError::Database(sqlx::Error::Database(error))
            if matches!(error.code().as_deref(), Some("40001" | "40P01" | "55P03"))
    )
}

#[cfg(test)]
#[path = "workflow_import_boot/tests.rs"]
mod tests;
