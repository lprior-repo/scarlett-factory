//! Local `GET /work-items/starters` over migrated Work and split cards.

use chrono::Utc;
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Transaction};

use super::factory_board_reads::work_starter_counts;
use super::factory_card_decisions::{CardDecision, waiting_cards};
use super::factory_intake_registry::{RegistryError, registry_snapshot};
use super::factory_metrics_storage::{MetricsStorageError, require_seeded_work};
use super::factory_projects::is_uuid;
use super::factory_work_item_reads::{WorkItemReadError, project_cards, scoped_project_exists};
use super::factory_work_item_split_migration::legacy_project_cards;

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

/// The original answers every count as zero when its project has no compiled Work board.
fn zero_starters() -> Value {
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

async fn read_only(pool: &PgPool) -> Result<Transaction<'_, Postgres>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

pub(super) async fn read(pool: &PgPool, org: &str, project: &str) -> Result<Read, ReadError> {
    if !is_uuid(project) {
        return Ok(Read::ProjectNotFound);
    }
    // Existence is checked before any board is seeded, as the original's project resolution does.
    let exists = {
        let mut tx = read_only(pool).await?;
        scoped_project_exists(&mut tx, org, project).await?
    };
    if !exists {
        return Ok(Read::ProjectNotFound);
    }
    // The original seeds and migrates the project's boards before it reads them. Board rows and
    // child tables both use the literal text scope, so an uppercase id gets its own empty board.
    let snapshot = registry_snapshot(pool, org, project).await?;
    let Some(work) = snapshot.work else {
        return Ok(Read::Native(zero_starters()));
    };
    let mut tx = read_only(pool).await?;
    match require_seeded_work(&mut *tx, org, project).await {
        Ok(()) => {}
        Err(MetricsStorageError::Sql(error)) => return Err(error.into()),
        Err(_) => return Ok(Read::Delegate),
    }
    let legacy = std::env::var("MASTRA_FACTORY_WORK_ITEM_SPLIT").as_deref() == Ok("dry-run");
    let listed = if legacy {
        legacy_project_cards(&mut tx, org, project).await
    } else {
        project_cards(&mut tx, org, project).await
    };
    let cards = match listed {
        Ok(Some(cards)) => cards,
        Ok(None) => return Ok(Read::Delegate),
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
    };
    let failed = waiting_cards(&mut tx, org, project, CardDecision::Failed).await?;
    tx.commit().await?;
    Ok(
        work_starter_counts(&work, &cards, &failed, Utc::now().timestamp_millis())
            .map_or_else(|| Read::Native(zero_starters()), Read::Native),
    )
}
