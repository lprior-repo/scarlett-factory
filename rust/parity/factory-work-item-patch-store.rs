//! Local split-table execution for Factory work-item PATCH updates.

use chrono::{SecondsFormat, Utc};
use serde_json::{Map, Value};
use sqlx::{PgConnection, PgPool, Row, types::Json};
use std::collections::{HashMap, HashSet};
use thiserror::Error;

use super::factory_feed_events::bump_board_version;
use super::factory_intake_registry::{RegistryError, registry};
use super::factory_metrics_storage::SplitWindow;
use super::factory_work_item_card_update as card_update;
use super::factory_work_item_parent::{self, Relation};
use super::factory_work_item_patch_source::{self, json_changed};
use super::factory_work_item_split_migration::{copy_legacy_card, copy_legacy_card_on};
use super::factory_work_item_wire::{CardWireError, card_wire};

#[derive(Debug, Error)]
pub(super) enum Error {
    #[error("work-item patch database operation failed: {0}")]
    Sql(#[from] sqlx::Error),
    #[error("work-item patch card projection failed: {0}")]
    Wire(#[from] CardWireError),
    #[error("work-item patch board registry failed: {0}")]
    Registry(#[from] RegistryError),
    // The shipped route rethrows unexpected update errors (board-work-items.js:418-424).
    #[error("work-item patch state is invalid: {0}")]
    InvalidState(&'static str),
}

pub(super) enum Outcome {
    Updated {
        item: Value,
        project: String,
        changed: bool,
    },
    NotFound,
    InvalidPatch,
    GovernedTransition,
    BoardAlreadyAssigned,
    BoardNotInstalled,
    InvalidMigrationPhase,
    RevisionConflict,
    InvalidRelation(&'static str),
}

struct Assignment<'a> {
    board: &'a str,
    stages: &'a Value,
    stage: &'a Value,
    expected_revision: i64,
}

/// Lazily copies a legacy target before split-mode PATCH, like `get` in the shipped route.
pub(super) async fn patch(
    pool: &PgPool,
    window: &SplitWindow,
    org: &str,
    user: &str,
    id: &str,
    patch: &Map<String, Value>,
) -> Result<Outcome, Error> {
    if std::env::var("MASTRA_FACTORY_WORK_ITEM_SPLIT").as_deref() == Ok("dry-run") {
        if let Some(outcome) = patch_legacy(pool, org, user, id, patch).await? {
            return Ok(outcome);
        }
    } else {
        // board-work-items.js:380-385 reads the card before applying its update; base.js:1598-1603
        // uses #cards, whose pending split copy is transactional (base.js:1005-1017).
        copy_legacy_card(pool, window, org, None, id).await?;
    }
    // The original validates against an unlocked snapshot before updating. Even if the
    // locked row still has no board, a different revision must reject the assignment.
    let assignment = if let Some(key) = patch.get("board").and_then(Value::as_str) {
        let row = sqlx::query(
            "SELECT b.factory_project_id, b.board, b.revision::bigint AS revision, \
             (SELECT s.source_type FROM factory_work_item_sources s \
              WHERE s.org_id = b.org_id AND s.factory_project_id = b.factory_project_id \
                AND s.work_item_id = b.work_item_id \
              ORDER BY s.role IS NOT DISTINCT FROM 'attached', s.created_at, s.id LIMIT 1) AS source_type \
             FROM factory_board_items b \
             JOIN factory_projects p ON p.org_id = b.org_id AND p.id::text = b.factory_project_id \
             WHERE b.org_id = $1 AND b.id = $2::uuid",
        )
        .bind(org)
        .bind(id)
        .fetch_optional(pool)
        .await?;
        let Some(row) = row else {
            return Ok(Outcome::NotFound);
        };
        let project: String = row.try_get("factory_project_id")?;
        let current: Option<String> = row.try_get("board")?;
        let source_type: Option<String> = row.try_get("source_type")?;
        if legacy_placement(current.as_deref(), source_type.as_deref()) {
            // The shipped updater reads legacy placements as assigned Work cards (legacy-review.js:99-129).
            return Ok(Outcome::BoardAlreadyAssigned);
        }
        let boards = registry(pool, org, &project).await?;
        if current.is_some() {
            return Ok(Outcome::BoardAlreadyAssigned);
        }
        let Some(board) = boards.iter().find(|board| board.arrival.id == key) else {
            return Ok(Outcome::BoardNotInstalled);
        };
        let Some(stages @ Value::Array(list)) = patch.get("stages") else {
            return Ok(Outcome::InvalidMigrationPhase);
        };
        let [stage] = list.as_slice() else {
            return Ok(Outcome::InvalidMigrationPhase);
        };
        if !stage
            .as_str()
            .is_some_and(|stage| board.arrival.phase_kinds.contains_key(stage))
        {
            return Ok(Outcome::InvalidMigrationPhase);
        }
        Some(Assignment {
            board: key,
            stages,
            stage,
            expected_revision: row.try_get("revision")?,
        })
    } else {
        None
    };
    let parent_patch = patch.get("parentWorkItemId");
    let (_project_guard, mut tx) = if parent_patch.is_some() {
        let Some(project) = relation_scope(pool, org, id).await? else {
            return Ok(Outcome::NotFound);
        };
        let (guard, tx) = factory_work_item_parent::begin(pool, org, &project).await?;
        (Some(guard), tx)
    } else {
        (None, pool.begin().await?)
    };
    let row = sqlx::query(
        "SELECT to_jsonb(b) AS board, b.work_item_id, b.factory_project_id, b.board AS board_kind \
         FROM factory_board_items b \
         JOIN factory_projects p ON p.org_id = b.org_id AND p.id::text = b.factory_project_id \
         WHERE b.org_id = $1 AND b.id = $2::uuid FOR UPDATE OF b",
    )
    .bind(org)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        return Ok(Outcome::NotFound);
    };

    let mut board: Value = row.try_get("board")?;
    let board_kind: Option<String> = row.try_get("board_kind")?;
    if let Some(assignment) = &assignment {
        if board_kind.is_some() {
            return Ok(Outcome::BoardAlreadyAssigned);
        }
        if board["revision"].as_i64() != Some(assignment.expected_revision) {
            return Ok(Outcome::RevisionConflict);
        }
    }
    let work_item_id: String = row.try_get("work_item_id")?;
    let project: String = row.try_get("factory_project_id")?;
    // Read the split work row after acquiring the card lock, so a concurrent writer
    // that released that lock is visible to this statement.
    let Some(mut work): Option<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(w) FROM factory_work_items w \
         WHERE w.id = $1::uuid AND w.org_id = $2 AND w.factory_project_id = $3",
    )
    .bind(&work_item_id)
    .bind(org)
    .bind(&project)
    .fetch_optional(&mut *tx)
    .await?
    else {
        // The shipped update returns 404 when its card update finds no row (board-work-items.js:410).
        return Ok(Outcome::NotFound);
    };
    let Json(mut sources): Json<Vec<Value>> = sqlx::query_scalar(
        "SELECT COALESCE(jsonb_agg(to_jsonb(s) ORDER BY s.created_at, s.id), '[]'::jsonb) \
         FROM factory_work_item_sources s \
         WHERE s.org_id = $1 AND s.factory_project_id = $2 AND s.work_item_id = $3",
    )
    .bind(org)
    .bind(&project)
    .bind(&work_item_id)
    .fetch_one(&mut *tx)
    .await?;
    let primary = sources
        .iter()
        .position(|source| source["role"] != "attached")
        .or_else(|| (!sources.is_empty()).then_some(0));
    let primary_type = primary.and_then(|index| sources[index]["source_type"].as_str());
    let legacy = legacy_placement(board_kind.as_deref(), primary_type);
    let review_in_use = if legacy || board_kind.as_deref() == Some("review") {
        legacy_review_in_use(&mut tx, org, &project).await?
    } else {
        false
    };
    let normalized =
        legacy && normalize_split_legacy_review(&mut board, review_in_use, primary_type);
    if assignment.is_none() && patch.contains_key("stages") {
        return Ok(Outcome::GovernedTransition);
    }
    let parent = parent_patch.and_then(Value::as_str);
    if let Some(parent) = parent {
        let Some(card_id) = board["id"].as_str() else {
            return Err(Error::InvalidState("board item has no id"));
        };
        match factory_work_item_parent::validate(&mut tx, org, &project, card_id, parent).await? {
            Relation::Valid => {}
            Relation::Legacy => {
                // update copies a missing legacy parent before validating the split project list
                // (base.js:1020-1025, 3025-3028; split-migration.js:263-291).
                copy_legacy_card_on(&mut tx, window, org, Some(&project), parent).await?;
                match factory_work_item_parent::validate(&mut tx, org, &project, card_id, parent)
                    .await?
                {
                    Relation::Valid => {}
                    Relation::Legacy => {
                        return Ok(Outcome::InvalidRelation(
                            "Related work item not found in this project.",
                        ));
                    }
                    Relation::Invalid(message) => return Ok(Outcome::InvalidRelation(message)),
                }
            }
            Relation::Invalid(message) => return Ok(Outcome::InvalidRelation(message)),
        }
    }
    let incoming_metadata = patch.get("metadata");
    let mut source_patch = if let (Some(index), Some(metadata)) = (primary, incoming_metadata) {
        let Some(plan) = factory_work_item_patch_source::plan(&board, &sources[index], metadata)
        else {
            return Err(Error::InvalidState(
                "provider source patch cannot be planned",
            ));
        };
        Some((index, plan))
    } else {
        None
    };

    let supplied_title = patch.get("title").and_then(Value::as_str);
    let supplied_description = patch.get("description");
    let title_changed = supplied_title.is_some_and(|value| work["title"].as_str() != Some(value));
    let description_changed =
        supplied_description.is_some_and(|value| value.as_str() != work["description"].as_str());
    let sessions = next_sessions(&board, patch.get("sessions"), user)?;
    let metadata = match source_patch.as_mut() {
        Some((_, plan)) => Some(plan.board.take()),
        None => next_metadata(&board, incoming_metadata),
    };
    if patch.contains_key("sessions") && sessions.is_none() {
        return Ok(Outcome::InvalidPatch);
    }
    let sessions = sessions.filter(|value| json_changed(board.get("sessions"), Some(value)));
    let metadata = metadata.filter(|value| json_changed(board.get("metadata"), Some(value)));
    let parent_changed = parent_patch.is_some() && parent != board["parent_board_item_id"].as_str();
    let stage_write = if let Some(assignment) = &assignment {
        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        let Some(history) = advance_history(&mut board, assignment.stage, user, &now) else {
            return Err(Error::InvalidState("board stage history is invalid"));
        };
        Some((history, now))
    } else {
        None
    };
    let board_changed = (title_changed && sources.is_empty())
        || description_changed
        || sessions.is_some()
        || metadata.is_some()
        || parent_changed
        || stage_write.is_some()
        || normalized;
    let wrote_work = title_changed || description_changed;

    if wrote_work {
        work = sqlx::query_scalar(
            "UPDATE factory_work_items w SET \
             title = CASE WHEN $4 THEN $5 ELSE title END, \
             description = CASE WHEN $6 THEN $7 ELSE description END, \
             revision = revision + 1, updated_at = date_trunc('milliseconds', clock_timestamp()) \
             WHERE w.id = $1::uuid AND w.org_id = $2 AND w.factory_project_id = $3 \
             RETURNING to_jsonb(w)",
        )
        .bind(&work_item_id)
        .bind(org)
        .bind(&project)
        .bind(title_changed)
        .bind(supplied_title)
        .bind(description_changed)
        .bind(supplied_description.and_then(Value::as_str))
        .fetch_one(&mut *tx)
        .await?;
    }
    let wrote_source = if let Some((index, plan)) = source_patch {
        plan.update_source(&mut tx, &mut sources[index]).await?
    } else {
        false
    };
    // A semantic no-op returns the current card; the route still audits the request.
    let changed = board_changed || wrote_work || wrote_source;
    let board: Value = if changed {
        sqlx::query_scalar(
            "UPDATE factory_board_items b SET \
         sessions = COALESCE($3, sessions), \
         metadata = CASE WHEN $4 THEN $5 ELSE metadata END, \
         parent_board_item_id = CASE WHEN $7 THEN $8 ELSE parent_board_item_id END, \
         board = COALESCE($9, b.board), \
         stages = COALESCE($10, b.stages), \
         stage_history = COALESCE($11, b.stage_history), \
         revision = revision + CASE WHEN $6 THEN 1 ELSE 0 END, \
         updated_at = CASE WHEN $6 THEN COALESCE($12::text::timestamptz, \
             date_trunc('milliseconds', statement_timestamp())) ELSE updated_at END, \
         changed_at = GREATEST(date_trunc('milliseconds', clock_timestamp()), \
             date_trunc('milliseconds', changed_at) + interval '1 millisecond') \
         WHERE b.org_id = $1 AND b.id = $2::uuid \
         RETURNING to_jsonb(b)",
        )
        .bind(org)
        .bind(id)
        .bind(sessions)
        .bind(metadata.is_some())
        .bind(metadata.filter(|value| !value.is_null()))
        .bind(board_changed)
        .bind(parent_changed)
        .bind(parent)
        .bind(
            assignment
                .as_ref()
                .map(|assignment| assignment.board)
                .or_else(|| normalized.then(|| board["board"].as_str()).flatten()),
        )
        .bind(
            assignment
                .as_ref()
                .map(|assignment| assignment.stages)
                .or_else(|| normalized.then_some(&board["stages"])),
        )
        .bind(
            stage_write
                .as_ref()
                .map(|(history, _)| history)
                .or_else(|| normalized.then_some(&board["stage_history"])),
        )
        .bind(stage_write.as_ref().map(|(_, now)| now.as_str()))
        .fetch_one(&mut *tx)
        .await?
    } else {
        board
    };

    let item = if legacy || board["board"].as_str() == Some("review") {
        legacy_split_wire(&board, &work, &sources)?
    } else {
        card_wire(&board, &work, &sources)?
    };
    tx.commit().await?;
    if changed {
        bump_board_version(pool, org, &project).await?;
    }
    Ok(Outcome::Updated {
        item,
        project,
        changed,
    })
}

fn legacy_placement(board: Option<&str>, source_type: Option<&str>) -> bool {
    board == Some("review") || (board.is_none() && source_type == Some("pull-request"))
}
// The shipped PATCH route reads and updates legacy rows through WorkItemsStorage (board-work-items.js:380-417; base.js:1598-1603).
async fn patch_legacy(
    pool: &PgPool,
    org: &str,
    user: &str,
    id: &str,
    patch: &Map<String, Value>,
) -> Result<Option<Outcome>, Error> {
    let table_exists: bool = sqlx::query_scalar("SELECT to_regclass('work_items') IS NOT NULL")
        .fetch_one(pool)
        .await?;
    if !table_exists {
        return Ok(None);
    }
    let project: Option<String> = sqlx::query_scalar(
        "SELECT w.factory_project_id FROM work_items w \
         JOIN factory_projects p ON p.org_id = w.org_id AND p.id::text = w.factory_project_id \
         WHERE w.org_id = $1 AND w.id = $2::uuid \
           AND NOT EXISTS (SELECT 1 FROM factory_board_items b WHERE b.org_id = w.org_id AND b.id = w.id) \
           AND NOT EXISTS (SELECT 1 FROM factory_board_item_tombstones t WHERE t.org_id = w.org_id AND t.id = w.id)",
    )
    .bind(org)
    .bind(id)
    .fetch_optional(pool)
    .await?;
    let Some(project) = project else {
        return Ok(None);
    };
    let (_guard, mut tx) = factory_work_item_parent::begin(pool, org, &project).await?;
    let Some(mut row): Option<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(w) FROM work_items w \
         JOIN factory_projects p ON p.org_id = w.org_id AND p.id::text = w.factory_project_id \
         WHERE w.org_id = $1 AND w.factory_project_id = $2 AND w.id = $3::uuid \
           AND NOT EXISTS (SELECT 1 FROM factory_board_items b WHERE b.org_id = w.org_id AND b.id = w.id) \
           AND NOT EXISTS (SELECT 1 FROM factory_board_item_tombstones t WHERE t.org_id = w.org_id AND t.id = w.id) \
         FOR UPDATE OF w",
    )
    .bind(org)
    .bind(&project)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(Some(Outcome::NotFound));
    };
    let board_key = patch.get("board").and_then(Value::as_str);
    let assignment = if let Some(key) = board_key {
        if !row["board"].is_null() {
            // Assignment checks the raw board before card storage normalizes it (board-work-items.js:386-394; cards.js:327-345).
            return Ok(Some(Outcome::BoardAlreadyAssigned));
        }
        let boards = registry(pool, org, &project).await?;
        let Some(board) = boards.iter().find(|board| board.arrival.id == key) else {
            return Ok(Some(Outcome::BoardNotInstalled));
        };
        let Some(Value::Array(stages)) = patch.get("stages") else {
            return Ok(Some(Outcome::InvalidMigrationPhase));
        };
        let [stage] = stages.as_slice() else {
            return Ok(Some(Outcome::InvalidMigrationPhase));
        };
        if !stage
            .as_str()
            .is_some_and(|stage| board.arrival.phase_kinds.contains_key(stage))
        {
            return Ok(Some(Outcome::InvalidMigrationPhase));
        }
        Some((key, stage))
    } else {
        if patch.contains_key("stages") {
            return Ok(Some(Outcome::GovernedTransition));
        }
        None
    };
    let original_board = row["board"].clone();
    let original_stages = row["stages"].clone();
    let original_history = row["stage_history"].clone();
    let review_in_use = legacy_review_in_use(&mut tx, org, &project).await?;
    // Legacy DTOs keep raw board columns unless this request assigns a board (base.js:206-212).
    if assignment.is_some() || row["board"].as_str() == Some("review") {
        normalize_legacy_review(&mut row, review_in_use);
    }
    let normalized = row["board"] != original_board
        || row["stages"] != original_stages
        || row["stage_history"] != original_history;
    let supplied_title = patch.get("title").and_then(Value::as_str);
    let supplied_description = patch.get("description");
    let title_changed = supplied_title.is_some_and(|title| row["title"].as_str() != Some(title));
    let description_changed =
        supplied_description.is_some_and(|value| value.as_str() != row["description"].as_str());
    let sessions = next_sessions(&row, patch.get("sessions"), user)?;
    let metadata = next_metadata(&row, patch.get("metadata"));
    if patch.contains_key("sessions") && sessions.is_none() {
        return Ok(Some(Outcome::InvalidPatch));
    }
    let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let assigned_history = assignment
        .as_ref()
        .and_then(|(_, stage)| advance_history(&mut row, stage, user, &now));
    let next_stages = assignment
        .map(|(_, stage)| serde_json::json!([stage]))
        .unwrap_or_else(|| row["stages"].clone());
    let next_history = assigned_history
        .clone()
        .unwrap_or_else(|| row["stage_history"].clone());
    let parent_supplied = patch.contains_key("parentWorkItemId");
    let parent = patch
        .get("parentWorkItemId")
        .filter(|value| !value.is_null());
    if let Some(parent) = parent.and_then(Value::as_str)
        && let Some(message) = validate_project_relation(&mut tx, org, &project, id, parent).await?
    {
        return Ok(Some(Outcome::InvalidRelation(message)));
    }
    let updated: Value = sqlx::query_scalar(
        "UPDATE work_items SET \
           title = CASE WHEN $4 THEN $5 ELSE title END, \
           description = CASE WHEN $6 THEN $7 ELSE description END, \
           board = CASE WHEN $8 THEN $9 ELSE board END, \
           stages = CASE WHEN $10 THEN $11::jsonb ELSE stages END, \
           stage_history = CASE WHEN $10 THEN $12::jsonb ELSE stage_history END, \
           sessions = COALESCE($13::jsonb, sessions), \
           metadata = CASE WHEN $14 THEN $15::jsonb ELSE metadata END, \
           parent_work_item_id = CASE WHEN $16 THEN $17 ELSE parent_work_item_id END, \
           revision = revision + 1, updated_at = $18::timestamptz \
         WHERE org_id = $1 AND factory_project_id = $2 AND id = $3::uuid \
         RETURNING to_jsonb(work_items)",
    )
    .bind(org)
    .bind(&project)
    .bind(id)
    .bind(title_changed)
    .bind(supplied_title)
    .bind(description_changed)
    .bind(supplied_description.and_then(Value::as_str))
    .bind(assignment.is_some() || normalized)
    .bind(assignment.map(|(board, _)| board).or(row["board"].as_str()))
    .bind(assignment.is_some() || normalized)
    .bind(&next_stages)
    .bind(next_history)
    .bind(sessions.filter(|value| json_changed(row.get("sessions"), Some(value))))
    .bind(patch.contains_key("metadata"))
    .bind(metadata.filter(|value| !value.is_null()))
    .bind(parent_supplied)
    .bind(parent.and_then(Value::as_str))
    .bind(&now)
    .fetch_one(&mut *tx)
    .await?;
    let item = legacy_card_wire(&updated, review_in_use)?;
    tx.commit().await?;
    bump_board_version(pool, org, &project).await?;
    Ok(Some(Outcome::Updated {
        item,
        project,
        changed: true,
    }))
}

async fn validate_project_relation(
    conn: &mut PgConnection,
    org: &str,
    project: &str,
    current: &str,
    parent: &str,
) -> Result<Option<&'static str>, sqlx::Error> {
    const SPLIT_CARDS: &str = "SELECT id::text, parent_board_item_id::text FROM factory_board_items \
         WHERE org_id = $1 AND factory_project_id = $2";
    const ALL_CARDS: &str = "SELECT b.id::text, b.parent_board_item_id::text FROM factory_board_items b \
         WHERE b.org_id = $1 AND b.factory_project_id = $2 \
         UNION ALL \
         SELECT w.id::text, w.parent_work_item_id::text FROM work_items w \
         WHERE w.org_id = $1 AND w.factory_project_id = $2 \
           AND NOT EXISTS (SELECT 1 FROM factory_board_items b \
                           WHERE b.org_id = w.org_id AND b.id = w.id) \
           AND NOT EXISTS (SELECT 1 FROM factory_board_item_tombstones t \
                           WHERE t.org_id = w.org_id AND t.id = w.id)";
    let legacy_table: bool = sqlx::query_scalar("SELECT to_regclass('work_items') IS NOT NULL")
        .fetch_one(&mut *conn)
        .await?;
    let sql = if legacy_table { ALL_CARDS } else { SPLIT_CARDS };
    let graph: HashMap<String, Option<String>> = sqlx::query_as(sql)
        .bind(org)
        .bind(project)
        .fetch_all(&mut *conn)
        .await?
        .into_iter()
        .collect();
    if !graph.contains_key(parent) {
        return Ok(Some("Related work item not found in this project."));
    }
    if current == parent {
        return Ok(Some("A work item cannot relate to itself."));
    }
    let mut visited = HashSet::new();
    let mut cursor = parent;
    while let Some(next) = graph.get(cursor).and_then(Option::as_deref) {
        if next == current {
            return Ok(Some("This relationship would create a cycle."));
        }
        if !visited.insert(cursor) {
            return Ok(Some("The related work item chain contains a cycle."));
        }
        cursor = next;
    }
    Ok(None)
}

pub(super) async fn legacy_review_in_use(
    conn: &mut PgConnection,
    org: &str,
    project: &str,
) -> Result<bool, sqlx::Error> {
    // The retired board remains active only while an open Review placement exists (legacy-review.js:21-53).
    let split_active: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM factory_board_items b \
         CROSS JOIN LATERAL jsonb_array_elements_text(COALESCE(b.stages::jsonb, '[]'::jsonb)) AS stage(value) \
         WHERE b.org_id = $1 AND b.factory_project_id = $2 AND b.board = 'review' \
           AND stage.value NOT IN ('done','canceled'))",
    )
    .bind(org)
    .bind(project)
    .fetch_one(&mut *conn)
    .await?;
    let legacy_table: bool = sqlx::query_scalar("SELECT to_regclass('work_items') IS NOT NULL")
        .fetch_one(&mut *conn)
        .await?;
    if !legacy_table {
        return Ok(split_active);
    }
    let legacy_active: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM work_items w \
         CROSS JOIN LATERAL jsonb_array_elements_text(COALESCE(w.stages::jsonb, '[]'::jsonb)) AS stage(value) \
         WHERE w.org_id = $1 AND w.factory_project_id = $2 AND w.board = 'review' \
           AND stage.value NOT IN ('done','canceled'))",
    )
    .bind(org)
    .bind(project)
    .fetch_one(&mut *conn)
    .await?;
    Ok(split_active || legacy_active)
}

// Work presents retired Review and boardless pull-request rows as Work/pr-review placements (legacy-review.js:102-129).
fn normalize_legacy_review(row: &mut Value, review_in_use: bool) {
    let board = row["board"].as_str();
    let pull_request = row["external_source"]["type"].as_str() == Some("pull-request");
    let legacy_review = board == Some("review") || board.is_none() && pull_request;
    if !legacy_review || review_in_use && board == Some("review") {
        return;
    }
    row["board"] = Value::String("work".into());
    if let Some(stages) = row["stages"].as_array_mut() {
        for stage in stages {
            if stage.as_str() == Some("review") {
                *stage = Value::String("pr-review".into());
            }
        }
    }
    if let Some(history) = row["stage_history"].as_array_mut() {
        for entry in history {
            if entry["stage"].as_str() == Some("review") {
                entry["stage"] = Value::String("pr-review".into());
            }
        }
    }
}
// Split rows use the same legacy Review projection before the patch is written (legacy-review.js:102-129).
pub(super) fn normalize_split_legacy_review(
    board: &mut Value,
    review_in_use: bool,
    primary_type: Option<&str>,
) -> bool {
    let original = board.clone();
    let board_kind = board["board"].as_str();
    let legacy_review = board_kind == Some("review")
        || board_kind.is_none() && primary_type == Some("pull-request");
    if !legacy_review || review_in_use && board_kind == Some("review") {
        return false;
    }
    board["board"] = Value::String("work".into());
    if let Some(stages) = board["stages"].as_array_mut() {
        for stage in stages {
            if stage.as_str() == Some("review") {
                *stage = Value::String("pr-review".into());
            }
        }
    }
    if let Some(history) = board["stage_history"].as_array_mut() {
        for entry in history {
            if entry["stage"].as_str() == Some("review") {
                entry["stage"] = Value::String("pr-review".into());
            }
        }
    }
    board != &original
}

fn legacy_split_wire(
    board: &Value,
    work: &Value,
    sources: &[Value],
) -> Result<Value, CardWireError> {
    let show_review = board["board"].as_str() == Some("review");
    let mut projected = board.clone();
    if show_review {
        projected["board"] = Value::String("work".into());
    }
    let mut wire = card_wire(&projected, work, sources)?;
    if show_review {
        wire["board"] = Value::String("review".into());
    }
    Ok(wire)
}

pub(super) fn legacy_card_wire(row: &Value, review_in_use: bool) -> Result<Value, CardWireError> {
    let show_review = review_in_use && row["board"].as_str() == Some("review");
    let boardless_pull_request =
        row["board"].is_null() && row["external_source"]["type"] == "pull-request";
    let mut board = row.clone();
    let board = board.as_object_mut().ok_or(CardWireError::Shape("board"))?;
    board.insert(
        "parent_board_item_id".into(),
        row["parent_work_item_id"].clone(),
    );
    board.insert("changed_at".into(), Value::Null);
    if boardless_pull_request {
        board.insert("board".into(), Value::String("work".into()));
    }
    if show_review {
        board.insert("board".into(), Value::String("work".into()));
    }
    let mut work = row.clone();
    let work = work.as_object_mut().ok_or(CardWireError::Shape("work"))?;
    work.insert("parent_work_item_id".into(), Value::Null);
    work.insert("revision".into(), Value::from(1));
    let source = legacy_source_row(row);
    let sources = source.as_slice();
    let mut wire = card_wire(
        &Value::Object(board.clone()),
        &Value::Object(work.clone()),
        sources,
    )?;
    // The legacy DTO preserves the stored external_source object (base.js:206-208).
    wire["externalSource"] = row.get("external_source").cloned().unwrap_or(Value::Null);
    if boardless_pull_request {
        wire["board"] = row["board"].clone();
    }
    if show_review {
        wire["board"] = Value::String("review".into());
    }
    Ok(wire)
}
// Legacy cards expose their embedded external source as the origin source in `joinCard` and derive
// its source key from integration/type/workspace/external id (cards.js:37-46; base.js:148-173).
fn legacy_source_row(row: &Value) -> Option<Value> {
    let external = row.get("external_source")?.as_object()?;
    let integration = external.get("integrationId")?.as_str()?;
    let source_type = external.get("type")?.as_str()?;
    let external_id = external.get("externalId")?.as_str()?;
    let workspace = external.get("workspaceId").cloned().unwrap_or(Value::Null);
    let workspace_key = workspace
        .as_str()
        .filter(|workspace| !workspace.is_empty())
        .map(|workspace| format!("{workspace}:"))
        .unwrap_or_default();
    let stored_external_id = format!("{source_type}:{workspace_key}{external_id}");
    let source_key = format!("{integration}:{source_type}:{workspace_key}{external_id}");
    let id = row.get("id")?.clone();
    let mut source = Map::new();
    source.insert("id".into(), id.clone());
    source.insert("work_item_id".into(), id);
    source.insert("provider".into(), Value::String(integration.into()));
    source.insert("integration_id".into(), Value::String(integration.into()));
    source.insert("source_type".into(), Value::String(source_type.into()));
    source.insert("workspace_id".into(), workspace);
    source.insert("external_id".into(), Value::String(stored_external_id));
    source.insert("source_key".into(), Value::String(source_key));
    for (column, external_key, fallback) in [
        ("key", "key", Value::Null),
        ("url", "url", Value::Null),
        ("state", "state", Value::Null),
        ("labels", "labels", Value::Array(Vec::new())),
        ("author", "author", Value::Null),
        ("metadata", "metadata", Value::Null),
        ("revision", "revision", Value::from(1)),
        ("synced_at", "syncedAt", Value::Null),
    ] {
        source.insert(
            column.into(),
            external.get(external_key).cloned().unwrap_or(fallback),
        );
    }
    source.insert("role".into(), Value::String("origin".into()));
    source.insert("created_at".into(), row.get("created_at")?.clone());
    source.insert("updated_at".into(), row.get("updated_at")?.clone());
    Some(Value::Object(source))
}

fn advance_history(board: &mut Value, next: &Value, user: &str, now: &str) -> Option<Value> {
    let history = board.get_mut("stage_history")?.take();
    let stages = board["stages"].as_array()?;
    card_update::apply_stage_transition(history, stages, std::slice::from_ref(next), user, now)
}

async fn relation_scope(pool: &PgPool, org: &str, id: &str) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT factory_project_id FROM factory_board_items WHERE org_id = $1 AND id = $2::uuid",
    )
    .bind(org)
    .bind(id)
    .fetch_optional(pool)
    .await
}

fn next_sessions(
    board: &Value,
    supplied: Option<&Value>,
    user: &str,
) -> Result<Option<Value>, Error> {
    let Some(incoming) = supplied.filter(|value| value.is_object()) else {
        return Ok(None);
    };
    card_update::merge_sessions(
        board.get("sessions").unwrap_or(&Value::Null),
        incoming,
        user,
    )
    .map(Some)
    .map_err(|_| Error::InvalidState("board sessions cannot be merged"))
}

fn next_metadata(board: &Value, supplied: Option<&Value>) -> Option<Value> {
    let supplied = supplied?;
    match supplied {
        Value::Null => Some(Value::Null),
        Value::Object(incoming) => {
            let mut metadata = board
                .get("metadata")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            for (key, value) in incoming {
                metadata.insert(key.clone(), value.clone());
            }
            Some(Value::Object(metadata))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::error::Error;

    use super::*;
    use crate::fresh_schema::ensure_public_schema;
    use crate::fresh_schema::tests::scratch_database;
    use serde_json::json;
    use sqlx::{Connection, PgConnection};

    const PROJECT: &str = "73000000-0000-4000-8000-0000000000a0";
    const BOARD: &str = "73000000-0000-4000-8000-000000000001";
    const WORK: &str = "73000000-0000-4000-8000-000000000002";
    const CARD: &str = "73000000-0000-4000-8000-000000000003";

    /// A fresh disposable database; `None` when the opt-in environment is absent.
    async fn open(tag: &str) -> Result<Option<(PgPool, PgConnection, String)>, Box<dyn Error>> {
        let Ok(database_url) = std::env::var("DATABASE_URL") else {
            eprintln!(
                "ignored: DATABASE_URL is absent; set it to a fresh disposable PostgreSQL database"
            );
            return Ok(None);
        };
        if std::env::var("SCARLETT_PARITY_DISPOSABLE_DB").as_deref() != Ok("yes") {
            eprintln!(
                "ignored: set SCARLETT_PARITY_DISPOSABLE_DB=yes to opt in to the disposable database test"
            );
            return Ok(None);
        }
        let (admin, options, name) = scratch_database(&database_url, tag).await?;
        let mut connection = PgConnection::connect_with(&options).await?;
        ensure_public_schema(&mut connection).await?;
        connection.close().await?;
        let pool = PgPool::connect_with(options).await?;
        Ok(Some((pool, admin, name)))
    }

    async fn finish(
        pool: PgPool,
        mut admin: PgConnection,
        name: String,
    ) -> Result<(), Box<dyn Error>> {
        pool.close().await;
        sqlx::query(&format!("DROP DATABASE {name}"))
            .execute(&mut admin)
            .await?;
        Ok(())
    }

    /// Seeds one card on the `work` board whose stored `sessions` is the given JSON text.
    async fn seed(pool: &PgPool, sessions: &str) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at)
             VALUES ($1::uuid, 'local', 'local', 'Fixture', now(), now())",
        )
        .bind(PROJECT)
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_boards (id, org_id, factory_project_id, board_key, name, position,
                 revision, created_by, created_at, updated_by, updated_at)
             VALUES ($1::uuid, 'local', $2, 'work', 'Work', 0, 1, 'local', now(), 'local', now())",
        )
        .bind(BOARD)
        .bind(PROJECT)
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_work_items (id, org_id, factory_project_id, title, revision, created_at, updated_at)
             VALUES ($1::uuid, 'local', $2, 'Fixture', 3, '2026-01-02T00:00:00Z', '2026-01-02T00:00:00Z')",
        )
        .bind(WORK)
        .bind(PROJECT)
        .execute(pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
                 stage_history, sessions, metadata, revision, autonomy_armed_at, created_by, created_at,
                 updated_at, changed_at)
             VALUES ($1::uuid, 'local', $2, $3, 'work', '[]'::jsonb, '[]'::jsonb, $4::jsonb,
                 NULL, 3, NULL, 'local', '2026-01-02T00:00:00Z', '2026-01-02T00:00:00Z', '2026-01-02T00:00:00Z')",
        )
        .bind(CARD)
        .bind(PROJECT)
        .bind(WORK)
        .bind(sessions)
        .execute(pool)
        .await?;
        Ok(())
    }

    async fn stored_sessions(pool: &PgPool) -> Result<Value, Box<dyn Error>> {
        let sessions: Json<Value> =
            sqlx::query_scalar("SELECT sessions FROM factory_board_items WHERE id = $1::uuid")
                .bind(CARD)
                .fetch_one(pool)
                .await?;
        Ok(sessions.0)
    }

    async fn patch_sessions(pool: &PgPool, sessions: Value) -> Result<Outcome, Box<dyn Error>> {
        let Value::Object(map) = json!({"sessions": sessions}) else {
            return Err("patch must be a JSON object".into());
        };
        Ok(patch(pool, &SplitWindow::default(), "local", "lewis", CARD, &map).await?)
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn sessions_patch_stamps_supplied_roles_and_keeps_others() -> Result<(), Box<dyn Error>> {
        // base.js:324-328 `{...current, ...stamped}`: the supplied role replaces, untouched roles stay.
        let Some((pool, admin, name)) = open("patch_sessions_merge").await? else {
            return Ok(());
        };
        seed(&pool, r#"{"dev":{"status":"old"},"qa":{"n":1}}"#).await?;
        let outcome = patch_sessions(&pool, json!({"dev": {"status": "new"}})).await?;
        assert!(matches!(outcome, Outcome::Updated { changed: true, .. }));
        assert_eq!(
            stored_sessions(&pool).await?,
            json!({"dev": {"status": "new", "startedBy": "lewis"}, "qa": {"n": 1}})
        );
        finish(pool, admin, name).await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn sessions_patch_merges_into_null_stored_sessions() -> Result<(), Box<dyn Error>> {
        // `{...null, ...stamped}` is just the stamped entries.
        let Some((pool, admin, name)) = open("patch_sessions_null").await? else {
            return Ok(());
        };
        seed(&pool, "null").await?;
        let outcome = patch_sessions(&pool, json!({"dev": {"status": "new"}})).await?;
        assert!(matches!(outcome, Outcome::Updated { changed: true, .. }));
        assert_eq!(
            stored_sessions(&pool).await?,
            json!({"dev": {"status": "new", "startedBy": "lewis"}})
        );
        finish(pool, admin, name).await
    }

    /// The card, its work item, its board and the board version, as stored.
    async fn durable_state(pool: &PgPool) -> Result<Value, Box<dyn Error>> {
        let card: Json<Value> =
            sqlx::query_scalar("SELECT to_jsonb(b) FROM factory_board_items b WHERE id = $1::uuid")
                .bind(CARD)
                .fetch_one(pool)
                .await?;
        let work: Json<Value> =
            sqlx::query_scalar("SELECT to_jsonb(w) FROM factory_work_items w WHERE id = $1::uuid")
                .bind(WORK)
                .fetch_one(pool)
                .await?;
        let board: Json<Value> =
            sqlx::query_scalar("SELECT to_jsonb(d) FROM factory_boards d WHERE id = $1::uuid")
                .bind(BOARD)
                .fetch_one(pool)
                .await?;
        let versions: Json<Value> = sqlx::query_scalar(
            "SELECT coalesce(jsonb_agg(to_jsonb(v)), '[]') FROM factory_board_versions v",
        )
        .fetch_one(pool)
        .await?;
        Ok(json!({"card": card.0, "work": work.0, "board": board.0, "versions": versions.0}))
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn sessions_patch_with_non_object_is_invalid_and_writes_nothing()
    -> Result<(), Box<dyn Error>> {
        // next_sessions yields None for a non-object, and a present `sessions` key then rejects the patch.
        let Some((pool, admin, name)) = open("patch_sessions_invalid").await? else {
            return Ok(());
        };
        seed(&pool, r#"{"dev":{"status":"old"}}"#).await?;
        let before = durable_state(&pool).await?;
        let outcome = patch_sessions(&pool, json!("x")).await?;
        assert!(matches!(outcome, Outcome::InvalidPatch));
        assert_eq!(durable_state(&pool).await?, before);
        assert_eq!(
            stored_sessions(&pool).await?,
            json!({"dev": {"status": "old"}})
        );
        finish(pool, admin, name).await
    }
}
