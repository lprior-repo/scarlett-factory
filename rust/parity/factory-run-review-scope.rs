//! Discriminator for a run's pull-request review phase.

use sqlx::{PgConnection, PgPool};

use super::factory_intake_registry::{RegistryError, keeps_review_placements, registry_snapshot};
use super::factory_session_repository::StoredRunCard;

/// Returns whether an attached PR will be reviewed at the card's current stage.
/// The public start body does not expose the coordinator's destination override.
/// The request project's boards load (and prepare) as `#boards.load` does
/// (start-coordinator.js:159); the card's own placement reads as its project sees it
/// (cards.js:183-187, legacy-review.js:121-130).
pub(super) async fn is_pull_request_review(
    pool: &PgPool,
    connection: &mut PgConnection,
    org: &str,
    project: &str,
    card: &StoredRunCard,
) -> Result<bool, RegistryError> {
    let snapshot = registry_snapshot(pool, org, project).await?;
    let board = card.board.as_deref();
    let keeps_review = if board == Some("review") {
        if card.project != project {
            keeps_review_placements(connection, org, &card.project).await?
        } else {
            snapshot.keeps_review_placements()
        }
    } else {
        false
    };
    let remapped = (board == Some("review") && !keeps_review)
        || (board.is_none() && card.primary_pull_request);
    let board = if remapped {
        "work"
    } else {
        board.unwrap_or("work")
    };
    let stage = card.stage.as_deref().map(|stage| {
        if remapped && stage == "review" {
            "pr-review"
        } else {
            stage
        }
    });
    Ok(stage.is_some_and(|stage| {
        snapshot.compile().into_iter().any(|entry| {
            entry.arrival.id == board && entry.arrival.pull_request_review.as_deref() == Some(stage)
        })
    }))
}
