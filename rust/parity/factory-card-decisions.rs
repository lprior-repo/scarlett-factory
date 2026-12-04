//! Project page used for starter failures and the session activity badge.

use std::collections::HashSet;

use sqlx::PgConnection;

pub(super) enum CardDecision {
    Failed,
    AwaitingPerson,
}

// Take the page before discarding unlinked entries or proposals: both consume a slot.
// Prefer the newest effect to any proposal, or keep a proposal if there is no effect.
const WAITING: &str = "SELECT work_item_id FROM ( \
    SELECT DISTINCT ON (work_item_id) work_item_id, status FROM ( \
        SELECT work_item_id, status, created_at, id FROM factory_deferred_decisions \
        WHERE org_id = $1 AND factory_project_id = $2 \
          AND status IN ('pending', 'proposed', 'leased', 'retry', 'failed') \
        ORDER BY created_at DESC, id DESC LIMIT 50 \
    ) AS page WHERE work_item_id IS NOT NULL \
    ORDER BY work_item_id, (status = 'proposed'), created_at DESC, id DESC \
) AS latest WHERE status = ANY($3)";

pub(super) async fn waiting_cards(
    connection: &mut PgConnection,
    org: &str,
    project: &str,
    state: CardDecision,
) -> Result<HashSet<String>, sqlx::Error> {
    let statuses: &[&str] = match state {
        CardDecision::Failed => &["failed"],
        CardDecision::AwaitingPerson => &["failed", "proposed"],
    };
    Ok(sqlx::query_scalar(WAITING)
        .bind(org)
        .bind(project)
        .bind(statuses)
        .fetch_all(connection)
        .await?
        .into_iter()
        .collect())
}
