//! Batched SQL hydration for linked-item projection and overtaken decision state.
//!
//! Persisted `work` and custom-board phase contexts are loaded from the scoped board tables.
//! Retired Review rows are resolved using the provider's project-level open-card rule.
//! The adapter does not read legacy `work_items`; callers must use it only after split readiness.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use serde_json::Value;
use sqlx::{PgPool, Row};

use super::factory_decision_attention::{LinkedItem, Session};

// Deferred decisions reference the board card ID, not the underlying work item ID.
const LINKED_ITEMS_SQL: &str = "SELECT b.id::text AS id, w.title, b.board, b.sessions \
    FROM factory_board_items b JOIN factory_work_items w \
      ON w.id::text = b.work_item_id AND w.org_id = b.org_id \
      AND w.factory_project_id = b.factory_project_id \
    WHERE b.org_id = $1 AND b.factory_project_id = $2 AND b.id = ANY($3::text[]::uuid[])";

const OVERTAKEN_CARDS_SQL: &str = "WITH review_state AS ( \
    SELECT EXISTS (SELECT 1 FROM factory_board_items open_review \
      WHERE open_review.org_id = $1 AND open_review.factory_project_id = $2 \
        AND open_review.board = 'review' \
        AND EXISTS (SELECT 1 FROM jsonb_array_elements_text(COALESCE(open_review.stages, '[]'::jsonb)) AS phase(value) \
          WHERE phase.value NOT IN ('done', 'canceled'))) AS in_use \
    ) SELECT b.id::text AS id, \
    EXISTS (SELECT 1 FROM factory_work_items w WHERE w.id::text = b.work_item_id \
      AND w.org_id = b.org_id AND w.factory_project_id = b.factory_project_id) AS has_work, \
    CASE WHEN b.board = 'review' AND NOT review_state.in_use \
      THEN 'work' ELSE COALESCE(b.board, 'work') END AS board, b.stage_history, \
    ((b.board = 'review' AND NOT review_state.in_use) \
      OR (b.board IS NULL AND source.source_type = 'pull-request')) IS TRUE AS alias_review \
    FROM factory_board_items b CROSS JOIN review_state LEFT JOIN LATERAL ( \
      SELECT s.source_type FROM factory_work_item_sources s \
      WHERE b.board IS NULL AND s.org_id = b.org_id \
        AND s.factory_project_id = b.factory_project_id AND s.work_item_id = b.work_item_id \
      ORDER BY (s.role IS NOT DISTINCT FROM 'attached'), s.created_at, s.id LIMIT 1 \
    ) source ON true WHERE b.org_id = $1 AND b.factory_project_id = $2 \
      AND b.id = ANY($3::text[]::uuid[])";

const PHASE_ROLES_SQL: &str = "SELECT board_key, phase_key, COALESCE(runner->>'context', 'work') AS context \
    FROM factory_board_phases WHERE org_id = $1 AND factory_project_id = $2 \
      AND board_key = ANY($3::text[]) AND kind = 'working'";

const SIBLING_TRANSITIONS_SQL: &str = "SELECT evaluation_id, decision->>'stage' AS stage \
    FROM factory_deferred_decisions WHERE org_id = $1 AND factory_project_id = $2 \
      AND evaluation_id = ANY($3::text[]) AND decision->>'type' = 'transition' \
      AND jsonb_typeof(decision->'stage') = 'string'";

#[derive(Clone, Debug)]
pub(super) struct StoredSession {
    pub role: String,
    pub session_id: String,
    pub thread_id: String,
}

#[derive(Clone, Debug)]
pub(super) struct StoredLinkedItem {
    pub id: String,
    pub title: String,
    pub board: Option<String>,
    pub sessions: Vec<StoredSession>,
}

impl StoredLinkedItem {
    pub(super) fn as_projection_item(&self) -> LinkedItem<'_> {
        LinkedItem {
            id: &self.id,
            title: Some(&self.title),
            board: self.board.as_deref(),
            sessions: self
                .sessions
                .iter()
                .map(|s| {
                    (
                        s.role.as_str(),
                        Session {
                            session_id: &s.session_id,
                            thread_id: &s.thread_id,
                        },
                    )
                })
                .collect(),
        }
    }
}

/// Loads all found linked items in one statement; absent work-item IDs are omitted.
pub(super) async fn linked_items(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    work_item_ids: &[&str],
) -> Result<HashMap<String, StoredLinkedItem>, sqlx::Error> {
    if work_item_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = sqlx::query(LINKED_ITEMS_SQL)
        .bind(org_id)
        .bind(project_id)
        .bind(work_item_ids)
        .fetch_all(pool)
        .await?;
    let mut found = HashMap::with_capacity(rows.len());
    for row in rows {
        let id: String = row.try_get("id")?;
        let sessions: Option<Value> = row.try_get("sessions")?;
        let mut parsed_sessions = Vec::new();
        if let Some(Value::Object(entries)) = sessions {
            parsed_sessions.reserve(entries.len());
            for (role, value) in entries {
                let Some(session_id) = value.get("sessionId").and_then(Value::as_str) else {
                    continue;
                };
                let Some(thread_id) = value.get("threadId").and_then(Value::as_str) else {
                    continue;
                };
                parsed_sessions.push(StoredSession {
                    role,
                    session_id: session_id.to_owned(),
                    thread_id: thread_id.to_owned(),
                });
            }
        }
        found.insert(
            id.clone(),
            StoredLinkedItem {
                id,
                title: row.try_get("title")?,
                board: row.try_get("board")?,
                sessions: parsed_sessions,
            },
        );
    }
    Ok(found)
}

#[derive(Clone, Copy, Debug)]
pub(super) struct OvertakenInput<'a> {
    pub id: &'a str,
    pub evaluation_id: &'a str,
    pub work_item_id: Option<&'a str>,
    pub created_at: DateTime<Utc>,
    pub role: Option<&'a str>,
    pub decision_type: Option<&'a str>,
    pub skill_name: Option<&'a str>,
}

#[derive(Debug, thiserror::Error)]
pub(super) enum OvertakenError {
    #[error(transparent)]
    Sql(#[from] sqlx::Error),
    #[error("board item `{0}` has no scoped work-item row")]
    MissingWorkItem(String),
    #[error("stage history for linked work item `{0}` is not a valid JSON history")]
    InvalidStageHistory(String),
}
#[derive(Clone)]
struct OvertakenCard {
    board: String,
    history: Vec<Value>,
    alias_review: bool,
}

/// Computes overtaken decision IDs with three bounded batch reads, not per-decision queries.
/// A decision whose linked item is absent is overtaken, matching the shipped provider.
pub(super) async fn overtaken_decision_ids(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    decisions: &[OvertakenInput<'_>],
) -> Result<HashSet<String>, OvertakenError> {
    let work_ids = unique(decisions.iter().filter_map(|d| d.work_item_id));
    let eval_ids = unique(decisions.iter().map(|d| d.evaluation_id));
    if decisions.is_empty() || work_ids.is_empty() {
        return Ok(HashSet::new());
    }
    let card_rows = sqlx::query(OVERTAKEN_CARDS_SQL)
        .bind(org_id)
        .bind(project_id)
        .bind(&work_ids)
        .fetch_all(pool)
        .await?;
    let mut cards = HashMap::with_capacity(card_rows.len());
    let mut board_keys = Vec::with_capacity(card_rows.len());
    for row in card_rows {
        let item_id: String = row.try_get("id")?;
        if !row.try_get::<bool, _>("has_work")? {
            return Err(OvertakenError::MissingWorkItem(item_id));
        }
        let board: Option<String> = row.try_get("board")?;
        let board = board.unwrap_or_else(|| "work".to_owned());
        // Phase roles are keyed by the linked item's resolved board, including custom boards.
        if !board_keys.contains(&board) {
            board_keys.push(board.clone());
        }
        let history_value: Value = row.try_get("stage_history")?;
        let history = parse_stage_history(history_value, &item_id)?;
        cards.insert(
            item_id,
            OvertakenCard {
                board,
                history,
                alias_review: row.try_get("alias_review")?,
            },
        );
    }
    let phase_rows = sqlx::query(PHASE_ROLES_SQL)
        .bind(org_id)
        .bind(project_id)
        .bind(&board_keys)
        .fetch_all(pool)
        .await?;
    let mut roles: HashMap<(String, String), String> = HashMap::with_capacity(phase_rows.len());
    for row in phase_rows {
        roles.insert(
            (row.try_get("board_key")?, row.try_get("phase_key")?),
            row.try_get("context")?,
        );
    }
    let transition_rows = sqlx::query(SIBLING_TRANSITIONS_SQL)
        .bind(org_id)
        .bind(project_id)
        .bind(&eval_ids)
        .fetch_all(pool)
        .await?;
    let mut siblings: HashMap<String, HashSet<String>> = HashMap::new();
    for row in transition_rows {
        let eval: String = row.try_get("evaluation_id")?;
        let stage: String = row.try_get("stage")?;
        siblings.entry(eval).or_default().insert(stage);
    }
    let mut overtaken = HashSet::new();
    for decision in decisions {
        let Some(work_id) = decision.work_item_id else {
            continue;
        };
        if decision.decision_type != Some("invokeSkill") || decision.role.is_none() {
            continue;
        }
        let Some(card) = cards.get(work_id) else {
            overtaken.insert(decision.id.to_owned());
            continue;
        };
        let changed = was_overtaken(decision, card, &roles, siblings.get(decision.evaluation_id));
        if changed {
            overtaken.insert(decision.id.to_owned());
        }
    }
    Ok(overtaken)
}

fn unique<'a>(values: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut seen = HashSet::new();
    values
        .filter(|value| seen.insert(*value))
        .map(str::to_owned)
        .collect()
}

fn was_overtaken(
    decision: &OvertakenInput<'_>,
    card: &OvertakenCard,
    roles: &HashMap<(String, String), String>,
    siblings: Option<&HashSet<String>>,
) -> bool {
    let Some(role) = decision.role else {
        return false;
    };
    let decided_at = decision.created_at.timestamp_millis();
    let carries = |stage: &str| {
        let stage = if card.alias_review && stage == "review" {
            "pr-review"
        } else {
            stage
        };
        let is_work_board = card.board == "work";
        if is_work_board && role == "plan" {
            return stage == "planning";
        }
        let carries_context = roles
            .get(&(card.board.clone(), stage.to_owned()))
            .is_some_and(|context| context == role);
        carries_context
            && (!is_work_board
                || role != "work"
                || (stage == "planning") == (decision.skill_name == Some("factory-plan")))
    };
    let active_when_decided = card.history.iter().any(|entry| {
        date_field(entry, "enteredAt").is_some_and(|entered| entered <= decided_at)
            && (entry.get("exitedAt").is_none()
                || date_field(entry, "exitedAt").is_some_and(|exited| exited > decided_at))
            && stage_field(entry, card.alias_review).is_some_and(carries)
    });
    card.history.iter().any(|entry| {
        entry.get("exitedAt").is_none()
            && date_field(entry, "enteredAt").is_some_and(|entered| entered > decided_at)
            && stage_field(entry, card.alias_review).is_some_and(|stage| {
                (active_when_decided || !carries(stage))
                    && siblings.is_none_or(|stages| !stages.contains(stage))
            })
    })
}

fn stage_field(entry: &Value, alias_review: bool) -> Option<&str> {
    let stage = entry.get("stage")?.as_str()?;
    Some(if alias_review && stage == "review" {
        "pr-review"
    } else {
        stage
    })
}

fn date_field(entry: &Value, key: &str) -> Option<i64> {
    let value = entry.get(key)?;
    if value.is_null() {
        return Some(0);
    }
    value
        .as_str()?
        .parse::<DateTime<Utc>>()
        .ok()
        .map(|date| date.timestamp_millis())
}
fn parse_stage_history(value: Value, item_id: &str) -> Result<Vec<Value>, OvertakenError> {
    let Some(entries) = value.as_array() else {
        return Err(OvertakenError::InvalidStageHistory(item_id.to_owned()));
    };
    let valid_entry = |entry: &Value| {
        entry.get("stage").and_then(Value::as_str).is_some()
            && date_field(entry, "enteredAt").is_some()
            && (entry.get("exitedAt").is_none()
                || entry.get("exitedAt").is_some_and(Value::is_null)
                || date_field(entry, "exitedAt").is_some())
    };
    if !entries.iter().all(valid_entry) {
        return Err(OvertakenError::InvalidStageHistory(item_id.to_owned()));
    }
    Ok(entries.clone())
}
