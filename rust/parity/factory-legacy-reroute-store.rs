//! Reroute in dry-run writes the legacy `work_items` row, as `moveCardToBoard` does through the
//! shipped work-items storage (`boards/relocate.js:15-55`, `work-items/base.js:335-342`).

use chrono::{SubsecRound, Utc};
use serde_json::{Value, json};
use sqlx::{PgPool, types::Json};

use super::factory_feed_events::{Feed, bump_board_version};
use super::factory_intake_reroute_store::{PlannedMove, supersede};
use super::factory_legacy_commit::apply_stage_transition;

#[derive(sqlx::FromRow)]
struct LegacyCard {
    board: Option<String>,
    revision: i32,
    stages: Json<Vec<Value>>,
    stage_history: Json<Vec<Value>>,
}

/// `expectedRevision` and `expectedBoard` are both checked by the conditional update; a
/// mismatch is `skipped` (relocate.js:44-48), reported here as `Ok(false)`.
pub(super) async fn move_card(
    pool: &PgPool,
    org: &str,
    project: &str,
    actor: &str,
    planned: &PlannedMove,
    feed: &Feed,
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let current: Option<LegacyCard> = sqlx::query_as(
        "SELECT board, revision, stages, stage_history FROM work_items \
         WHERE org_id = $1 AND factory_project_id = $2 AND id = $3::uuid FOR UPDATE",
    )
    .bind(org)
    .bind(project)
    .bind(planned.id())
    .fetch_optional(&mut *tx)
    .await?;
    let Some(current) = current else {
        return Ok(false);
    };
    if i64::from(current.revision) != planned.revision()
        || current.board.as_deref() != planned.raw_board()
    {
        return Ok(false);
    }

    let now = Utc::now().trunc_subsecs(3);
    let mut history = current.stage_history.0;
    let new = [json!(planned.to_phase())];
    apply_stage_transition(&mut history, &current.stages.0, &new, actor, now);
    sqlx::query(
        "UPDATE work_items SET board = $4, stages = $5, stage_history = $6, \
           revision = revision + 1, updated_at = $7 \
         WHERE org_id = $1 AND factory_project_id = $2 AND id = $3::uuid",
    )
    .bind(org)
    .bind(project)
    .bind(planned.id())
    .bind(planned.to())
    .bind(Json(new))
    .bind(Json(history))
    .bind(now)
    .execute(&mut *tx)
    .await?;
    bump_board_version(&mut *tx, org, project).await?;
    tx.commit().await?;

    feed.touch(project);
    supersede(pool, org, project, planned.id(), feed).await?;
    Ok(true)
}
