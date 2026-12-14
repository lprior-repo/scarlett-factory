use chrono::{SecondsFormat, SubsecRound, Utc};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool, types::Json};

use super::factory_feed_events::{Feed, bump_board_version};
use super::factory_intake_order_compare::{ArrivalBoard, PhaseKind};
use super::factory_intake_registry::RegisteredBoard;
use super::factory_intake_sample::{SampleError, UntouchedCard};

pub(super) struct PlannedMove {
    pub(super) id: String,
    pub(super) revision: i64,
    pub(super) expected_board: Option<String>,
    pub(super) raw_board: Option<String>,
    pub(super) from_phase: String,
    pub(super) to: String,
    pub(super) to_phase: String,
    pub(super) route: String,
}

impl PlannedMove {
    pub(super) fn new(
        card: UntouchedCard<'_, '_>,
        target: &ArrivalBoard,
        route: &str,
    ) -> Result<Self, SampleError> {
        Ok(Self {
            id: card.stored["id"].as_str().ok_or(SampleError::Shape)?.into(),
            revision: card.stored["revision"].as_i64().ok_or(SampleError::Shape)?,
            expected_board: card.board.map(str::to_owned),
            raw_board: card.stored["board"].as_str().map(str::to_owned),
            from_phase: card.current.initial_phase.clone(),
            to: target.id.clone(),
            to_phase: target.initial_phase.clone(),
            route: route.to_owned(),
        })
    }

    pub(super) fn id(&self) -> &str {
        &self.id
    }

    pub(super) fn revision(&self) -> i64 {
        self.revision
    }

    pub(super) fn raw_board(&self) -> Option<&str> {
        self.raw_board.as_deref()
    }

    pub(super) fn to(&self) -> &str {
        &self.to
    }

    pub(super) fn to_phase(&self) -> &str {
        &self.to_phase
    }

    pub(super) fn can_move(&self, boards: &[RegisteredBoard]) -> bool {
        boards.iter().any(|board| {
            board.arrival.id == self.to && board.arrival.phase_kinds.contains_key(&self.to_phase)
        }) && boards.iter().any(|board| {
            board.arrival.id == self.expected_board.as_deref().unwrap_or("work")
                && board.arrival.phase_kinds.get(&self.from_phase) != Some(&PhaseKind::Terminal)
        })
    }
}

#[derive(sqlx::FromRow)]
struct CurrentCard {
    board: Option<String>,
    revision: i32,
    stages: Json<Vec<String>>,
    stage_history: Json<Vec<Value>>,
    primary_source_type: Option<String>,
}

pub(super) async fn move_card(
    pool: &PgPool,
    org: &str,
    project: &str,
    actor: &str,
    planned: &PlannedMove,
    keeps_review: bool,
    feed: &Feed,
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let current: Option<CurrentCard> = sqlx::query_as(
        "SELECT b.board, b.revision, b.stages, b.stage_history, \
           CASE WHEN b.board IS NULL THEN (SELECT s.source_type FROM factory_work_item_sources s \
             WHERE s.work_item_id = b.work_item_id \
             ORDER BY (s.role IS NOT DISTINCT FROM 'attached'), s.created_at, s.id LIMIT 1) \
           END AS primary_source_type \
         FROM factory_board_items b WHERE b.org_id = $1 AND b.factory_project_id = $2 \
           AND b.id = $3::uuid FOR UPDATE OF b",
    )
    .bind(org)
    .bind(project)
    .bind(&planned.id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(mut current) = current else {
        return Ok(false);
    };
    let stored_board = current.board.as_deref();
    let aliases_review = (stored_board == Some("review") && !keeps_review)
        || (stored_board.is_none()
            && current.primary_source_type.as_deref() == Some("pull-request"));
    let logical_board = if aliases_review {
        Some("work")
    } else {
        stored_board
    };
    if i64::from(current.revision) != planned.revision
        || logical_board != planned.expected_board.as_deref()
    {
        return Ok(false);
    }

    let now = Utc::now().trunc_subsecs(3);
    let timestamp = now.to_rfc3339_opts(SecondsFormat::Millis, true);
    if aliases_review {
        for stage in current.stages.iter_mut().filter(|stage| *stage == "review") {
            "pr-review".clone_into(stage);
        }
        for entry in &mut current.stage_history.0 {
            if entry["stage"] == "review" {
                entry["stage"] = json!("pr-review");
            }
        }
    }
    for stage in current
        .stages
        .iter()
        .filter(|stage| *stage != &planned.to_phase)
    {
        if let Some(active) = current
            .stage_history
            .iter_mut()
            .rev()
            .find(|entry| entry["stage"] == *stage && entry.get("exitedAt").is_none())
        {
            active["exitedAt"] = json!(timestamp);
            active["exitedBy"] = json!(actor);
        }
    }
    if !current.stages.contains(&planned.to_phase) {
        current
            .stage_history
            .push(json!({"stage":planned.to_phase,"enteredAt":timestamp,"by":actor}));
    }
    let board = if aliases_review && planned.to == "review" {
        "work"
    } else {
        &planned.to
    };
    sqlx::query(
        "UPDATE factory_board_items SET board = $4, stages = $5, stage_history = $6, \
           revision = revision + 1, updated_at = $7, \
           changed_at = GREATEST(date_trunc('milliseconds', clock_timestamp()), \
             date_trunc('milliseconds', changed_at) + interval '1 millisecond') \
         WHERE org_id = $1 AND factory_project_id = $2 AND id = $3::uuid",
    )
    .bind(org)
    .bind(project)
    .bind(&planned.id)
    .bind(board)
    .bind(Json([planned.to_phase.as_str()]))
    .bind(current.stage_history)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    let superseded = supersede_in_transaction(&mut tx, org, project, &planned.id, now).await?;
    tx.commit().await?;

    bump_board_version(pool, org, project).await?;
    feed.touch(project);
    if superseded {
        feed.touch(project);
    }
    Ok(true)
}

pub(super) async fn supersede(
    pool: &PgPool,
    org: &str,
    project: &str,
    card: &str,
    feed: &Feed,
) -> Result<(), sqlx::Error> {
    let now = Utc::now().trunc_subsecs(3);
    let mut tx = pool.begin().await?;
    let changed = supersede_in_transaction(&mut tx, org, project, card, now).await?;
    tx.commit().await?;
    if changed {
        feed.touch(project);
    }
    Ok(())
}

async fn supersede_in_transaction(
    connection: &mut PgConnection,
    org: &str,
    project: &str,
    card: &str,
    now: chrono::DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let pending: Vec<(String, String)> = sqlx::query_as(
        "SELECT d.id::text, COALESCE(r.status,d.status) FROM factory_deferred_decisions d \
         LEFT JOIN factory_gitlab_authoring_retries r ON r.decision_id=d.id AND r.org_id=d.org_id \
           AND r.factory_project_id=d.factory_project_id AND r.evaluation_id=d.evaluation_id \
           AND r.work_item_id=d.work_item_id AND r.idempotency_key=d.idempotency_key AND r.decision=d.decision \
         WHERE d.org_id = $1 AND d.factory_project_id = $2 AND d.work_item_id = $3 \
           AND (d.status IN ('proposed', 'failed') OR r.status IN ('proposed', 'failed'))",
    )
    .bind(org)
    .bind(project)
    .bind(card)
    .fetch_all(&mut *connection)
    .await?;
    let mut any_changed = false;
    for (id, status) in pending {
        let sidecar_changed: bool = sqlx::query_scalar(
            "WITH retired AS (UPDATE factory_gitlab_authoring_retries r SET status='superseded', \
               lease_owner=NULL, lease_expires_at=NULL, updated_at=$5, \
               completed_at=CASE WHEN $4='proposed' THEN $5 ELSE r.completed_at END \
             FROM factory_deferred_decisions d WHERE r.decision_id=d.id AND r.org_id=d.org_id \
               AND r.factory_project_id=d.factory_project_id AND r.evaluation_id=d.evaluation_id \
               AND r.work_item_id=d.work_item_id AND r.idempotency_key=d.idempotency_key AND r.decision=d.decision \
               AND d.org_id=$1 AND d.factory_project_id=$2 AND d.id=$3::uuid AND d.status='succeeded' \
               AND r.status=$4 RETURNING COALESCE(r.failure_occurrence,0) AS occurrence), receipts AS ( \
               DELETE FROM factory_attention_receipts USING retired \
               WHERE org_id=$1 AND factory_project_id=$2 AND source_id=$3 \
                 AND kind=CASE WHEN $4='proposed' THEN 'automation-proposed' ELSE 'automation-failed' END \
                 AND factory_attention_receipts.occurrence=CASE WHEN $4='proposed' THEN 0 ELSE retired.occurrence END \
             ) SELECT EXISTS(SELECT FROM retired)",
        )
        .bind(org)
        .bind(project)
        .bind(&id)
        .bind(&status)
        .bind(now)
        .fetch_one(&mut *connection)
        .await?;
        let legacy_changed: bool = sqlx::query_scalar(
            "WITH retired AS (UPDATE factory_deferred_decisions SET status = 'superseded', \
               updated_at = $5, completed_at = CASE WHEN $4 = 'proposed' THEN $5 ELSE completed_at END \
             WHERE org_id = $1 AND factory_project_id = $2 AND id = $3::text::uuid AND status = $4 \
             RETURNING COALESCE(failure_occurrence, 0) AS occurrence), receipts AS ( \
               DELETE FROM factory_attention_receipts USING retired \
               WHERE org_id = $1 AND factory_project_id = $2 AND source_id = $3::text \
                 AND kind = CASE WHEN $4 = 'proposed' THEN 'automation-proposed' ELSE 'automation-failed' END \
                 AND factory_attention_receipts.occurrence = CASE WHEN $4 = 'proposed' THEN 0 ELSE retired.occurrence END \
             ) SELECT EXISTS(SELECT FROM retired)",
        )
        .bind(org)
        .bind(project)
        .bind(&id)
        .bind(&status)
        .bind(now)
        .fetch_one(&mut *connection)
        .await?;
        if sidecar_changed || legacy_changed {
            any_changed = true;
        }
    }
    Ok(any_changed)
}
