//! Local `GET /work-items/starters` over migrated Work and split cards.

use chrono::Utc;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::factory_board_reads::work_starter_counts;
use super::factory_card_decisions::{CardDecision, waiting_cards};
use super::factory_intake_registry::{RegistryError, load_work_board, registry_snapshot};
use super::factory_legacy_work_items;
use super::factory_metrics_storage::{MetricsStorageError, require_seeded_work};
use super::factory_projects::is_uuid;
use super::factory_work_item_reads::{
    WorkItemReadError, begin_read, project_cards, scoped_project_exists, split_dry_run,
};

#[derive(Debug, thiserror::Error)]
pub(super) enum ReadError {
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
    #[error(transparent)]
    Registry(#[from] RegistryError),
    #[error(transparent)]
    Cards(#[from] WorkItemReadError),
}

pub(super) enum Read {
    Native(Value),
    ProjectNotFound,
    Delegate,
    CorruptLinkage {
        board_id: String,
        work_item_id: String,
    },
}

pub(super) async fn read(pool: &PgPool, org: &str, project: &str) -> Result<Read, ReadError> {
    if !is_uuid(project) {
        return Ok(Read::ProjectNotFound);
    }
    let mut tx = begin_read(pool).await?;
    if !scoped_project_exists(&mut tx, org, project).await? {
        return Ok(Read::ProjectNotFound);
    }
    // The original's `boards.load` seeds a project whose Work board is not stored yet before it
    // reads the board (project-boards.js describe). The seed commits outside this snapshot, so the
    // snapshot is reopened after it. Board and card rows compare the raw id text, so an uppercase
    // id matches no stored Work board and takes this path too.
    match require_seeded_work(&mut *tx, org, project).await {
        Ok(()) => {}
        Err(MetricsStorageError::Sql(error)) => return Err(error.into()),
        Err(_) => {
            tx.rollback().await?;
            registry_snapshot(pool, org, project).await?;
            tx = begin_read(pool).await?;
        }
    }
    // An absent Work board answers the zero counts without reading cards (work-item-starters.js:115).
    let Some(board) = load_work_board(&mut tx, org, project).await? else {
        tx.commit().await?;
        return Ok(Read::Native(zero_counts()));
    };
    // Split dry-run keeps every card in the legacy `work_items` table (cards.js:212-228), so its
    // cards are read from there and the split card read is skipped.
    let cards = if split_dry_run() {
        None
    } else {
        Some(match project_cards(&mut tx, org, project).await {
            Ok(cards) => cards,
            Err(WorkItemReadError::MissingWorkItem {
                board_id,
                work_item_id,
            }) => {
                return Ok(Read::CorruptLinkage {
                    board_id,
                    work_item_id,
                });
            }
            Err(error) => return Err(error.into()),
        })
    };
    let failed = waiting_cards(&mut tx, org, project, CardDecision::Failed).await?;
    tx.commit().await?;
    let cards = match cards {
        Some(cards) => cards,
        None => factory_legacy_work_items::list(pool, org, project).await?,
    };
    Ok(
        work_starter_counts(&board, &cards, &failed, Utc::now().timestamp_millis())
            .map_or(Read::Delegate, Read::Native),
    )
}

/// The starter counts of a project without a Work board (work-item-starters.js:106-114).
fn zero_counts() -> Value {
    json!({
        "failed": 0,
        "changesRequested": 0,
        "review": {"count": 0},
        "undecided": 0,
        "untriaged": 0,
        "unplannedBugs": 0,
        "stale": 0,
    })
}
