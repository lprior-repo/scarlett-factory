//! Local split-table execution for ordinary Factory work-item PATCH updates.

use serde_json::{Map, Value};
use sqlx::{PgPool, Row, types::Json};
use thiserror::Error;

use super::factory_http_snapshot::write_js_object;
use super::factory_work_item_wire::{CardWireError, card_wire};

#[derive(Debug, Error)]
pub(super) enum Error {
    #[error("work-item patch database operation failed: {0}")]
    Sql(#[from] sqlx::Error),
    #[error("work-item patch card projection failed: {0}")]
    Wire(#[from] CardWireError),
}

pub(super) enum Outcome {
    Updated {
        item: Value,
        project: String,
        changed: bool,
    },
    NotFound,
    GovernedTransition,
    BoardAlreadyAssigned,
    Fallback,
}

/// Updates a card only when the request can be reproduced without legacy migration or governance.
pub(super) async fn patch(
    pool: &PgPool,
    org: &str,
    user: &str,
    id: &str,
    patch: &Map<String, Value>,
) -> Result<Outcome, Error> {
    let mut tx = pool.begin().await?;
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
        let legacy: bool = sqlx::query_scalar("SELECT to_regclass('work_items') IS NOT NULL")
            .fetch_one(&mut *tx)
            .await?;
        if legacy {
            let old_card: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM work_items w \
                 JOIN factory_projects p ON p.org_id = w.org_id \
                     AND p.id::text = w.factory_project_id \
                 WHERE w.org_id = $1 AND w.id = $2::uuid)",
            )
            .bind(org)
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
            if old_card {
                return Ok(Outcome::Fallback);
            }
        }
        return Ok(Outcome::NotFound);
    };

    let board: Value = row.try_get("board")?;
    let board_kind: Option<String> = row.try_get("board_kind")?;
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
        return Ok(Outcome::Fallback);
    };
    let Json(sources): Json<Vec<Value>> = sqlx::query_scalar(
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
        .find(|source| source["role"] != "attached")
        .or_else(|| sources.first());
    if board_kind.as_deref() == Some("review")
        || (board_kind.is_none()
            && primary.and_then(|source| source["source_type"].as_str()) == Some("pull-request"))
    {
        return Ok(Outcome::Fallback);
    }
    if patch.contains_key("board") {
        return Ok(if board_kind.is_some() {
            Outcome::BoardAlreadyAssigned
        } else {
            Outcome::Fallback
        });
    }
    if patch.contains_key("stages") {
        return Ok(Outcome::GovernedTransition);
    }
    if patch.contains_key("parentWorkItemId") {
        return Ok(Outcome::Fallback);
    }
    if patch.contains_key("metadata") && !sources.is_empty() {
        return Ok(Outcome::Fallback);
    }

    let supplied_title = patch.get("title").and_then(Value::as_str);
    let supplied_description = patch.get("description");
    let title_changed = supplied_title.is_some_and(|value| work["title"].as_str() != Some(value));
    let description_changed =
        supplied_description.is_some_and(|value| value.as_str() != work["description"].as_str());
    let sessions = next_sessions(&board, patch.get("sessions"), user);
    let metadata = next_metadata(&board, patch.get("metadata"));
    if patch.contains_key("sessions") && sessions.is_none() {
        return Ok(Outcome::Fallback);
    }
    let sessions = sessions.filter(|value| changed(&board["sessions"], value));
    let metadata = metadata.filter(|value| changed(&board["metadata"], value));
    let board_changed = (title_changed && sources.is_empty())
        || description_changed
        || sessions.is_some()
        || metadata.is_some();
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
    // A semantic no-op returns the current card; the route still audits the request.
    let changed = board_changed || wrote_work;
    let board: Value = if changed {
        sqlx::query_scalar(
            "UPDATE factory_board_items b SET \
         sessions = COALESCE($3, sessions), \
         metadata = CASE WHEN $4 THEN $5 ELSE metadata END, \
         revision = revision + CASE WHEN $6 THEN 1 ELSE 0 END, \
         updated_at = CASE WHEN $6 THEN date_trunc('milliseconds', statement_timestamp()) ELSE updated_at END, \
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
    .fetch_one(&mut *tx)
    .await?
    } else {
        board
    };

    let item = card_wire(&board, &work, &sources)?;
    tx.commit().await?;
    if changed {
        // The original bumps the opaque board version only after the card
        // transaction commits, then signals its feed listeners.
        sqlx::query(
            "INSERT INTO factory_board_versions (id, org_id, factory_project_id, version, updated_at) \
             VALUES (gen_random_uuid(), $1, $2, gen_random_uuid()::text, \
                     date_trunc('milliseconds', clock_timestamp())) \
             ON CONFLICT (org_id, factory_project_id) DO UPDATE \
                 SET version = excluded.version, updated_at = excluded.updated_at",
        )
        .bind(org)
        .bind(&project)
        .execute(pool)
        .await?;
    }
    Ok(Outcome::Updated {
        item,
        project,
        changed,
    })
}

fn next_sessions(board: &Value, supplied: Option<&Value>, user: &str) -> Option<Value> {
    let Value::Object(incoming) = supplied? else {
        return None;
    };
    let mut sessions = board.get("sessions")?.as_object()?.clone();
    for (role, session) in incoming {
        let Value::Object(session) = session else {
            return None;
        };
        let mut stamped = session.clone();
        stamped.insert("startedBy".into(), Value::String(user.to_owned()));
        sessions.insert(role.clone(), Value::Object(stamped));
    }
    Some(Value::Object(sessions))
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

fn changed(prior: &Value, next: &Value) -> bool {
    if prior != next {
        return true;
    }
    let (Some(prior), Some(next)) = (prior.as_object(), next.as_object()) else {
        return false;
    };
    // Cards.updateAtomic compares JSON.stringify strings, including object insertion order.
    let mut before = String::new();
    let mut after = String::new();
    write_js_object(prior, &mut before);
    write_js_object(next, &mut after);
    before != after
}
