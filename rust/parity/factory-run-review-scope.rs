//! Read-only discriminator for a run's pull-request review phase.

use sqlx::PgConnection;

use super::factory_intake_registry::{RegistryError, ready_registry_snapshot};
use super::factory_session_repository::StoredRunCard;

/// Returns whether an attached PR will be reviewed at the card's current stage.
/// The public start body does not expose the coordinator's destination override.
pub(super) async fn is_pull_request_review(
    connection: &mut PgConnection,
    org: &str,
    project: &str,
    card: &StoredRunCard,
) -> Result<Option<bool>, RegistryError> {
    let Some(snapshot) = ready_registry_snapshot(connection, org, project).await? else {
        return Ok(None);
    };
    let board = card.board.as_deref();
    let keeps_review = if board == Some("review") {
        if card.project != project {
            let Some(own) = ready_registry_snapshot(connection, org, &card.project).await? else {
                return Ok(None);
            };
            own.keeps_review_placements()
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
    Ok(Some(stage.is_some_and(|stage| {
        snapshot.compile().into_iter().any(|entry| {
            entry.arrival.id == board && entry.arrival.pull_request_review.as_deref() == Some(stage)
        })
    })))
}
