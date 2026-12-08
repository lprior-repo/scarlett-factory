//! Local `GET /work-items/starters` over migrated Work and split cards.

use chrono::Utc;
use serde_json::Value;
use sqlx::PgPool;

use super::factory_board_reads::work_starter_counts;
use super::factory_card_decisions::{CardDecision, waiting_cards};
use super::factory_intake_registry::{RegistryError, load_work_board};
use super::factory_metrics_storage::{MetricsStorageError, require_seeded_work};
use super::factory_projects::is_uuid;
use super::factory_work_item_reads::{WorkItemReadError, project_cards, scoped_project_exists};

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
}

pub(super) async fn read(pool: &PgPool, org: &str, project: &str) -> Result<Read, ReadError> {
    if !is_uuid(project) {
        return Ok(Read::ProjectNotFound);
    }
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    if !scoped_project_exists(&mut tx, org, project).await? {
        return Ok(Read::ProjectNotFound);
    }
    // Project IDs are UUIDs; the child tables use the literal text scope.
    if project.bytes().any(|byte| byte.is_ascii_uppercase())
        || std::env::var("MASTRA_FACTORY_WORK_ITEM_SPLIT").as_deref() == Ok("dry-run")
    {
        return Ok(Read::Delegate);
    }
    match require_seeded_work(&mut *tx, org, project).await {
        Ok(()) => {}
        Err(MetricsStorageError::Sql(error)) => return Err(error.into()),
        Err(_) => return Ok(Read::Delegate),
    }
    let Some(board) = load_work_board(&mut tx, org, project).await? else {
        return Ok(Read::Delegate);
    };
    let Some(cards) = project_cards(&mut tx, org, project).await? else {
        return Ok(Read::Delegate);
    };
    let failed = waiting_cards(&mut tx, org, project, CardDecision::Failed).await?;
    tx.commit().await?;
    Ok(
        work_starter_counts(&board, &cards, &failed, Utc::now().timestamp_millis())
            .map_or(Read::Delegate, Read::Native),
    )
}
