use axum::http::HeaderMap;
use chrono::{SecondsFormat, Utc};
use serde_json::{Map, Value, json};
use sqlx::{PgConnection, PgPool, Row, types::Json};
use thiserror::Error;

use super::audit_write;
use super::feed_events::bump_board_version;
use super::intake_registry::{RegistryError, registry};
use super::work_item_card_update as card_update;
use super::work_item_parent::{self, Relation};
use super::work_item_patch_input::FIELDS;
use super::work_item_patch_source::{self, json_changed, merge_metadata, text_changed};
use super::factory_work_item_wire::{CardWireError, card_wire, retained_review_card_wire};

#[derive(Debug, Error)]
pub(super) enum Error {
    #[error("work-item patch database operation failed: {0}")]
    Sql(#[from] sqlx::Error),
    #[error("work-item patch card projection failed: {0}")]
    Wire(#[from] CardWireError),
    #[error("work-item patch board registry failed: {0}")]
    Registry(#[from] RegistryError),
    #[error("work-item patch audit write failed: {0}")]
    Audit(#[from] audit_write::Error),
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
    project: String,
    board: &'a str,
    stages: &'a Value,
    stage: &'a Value,
    expected_revision: i64,
}

pub(super) async fn patch(
    pool: &PgPool,
    org: &str,
    user: &str,
    project: Option<&str>,
    id: &str,
    patch: &Map<String, Value>,
    expected: Option<(u64, u64)>,
    headers: &HeaderMap,
) -> Result<Outcome, Error> {
    let assignment = if let Some(key) = patch.get("board").and_then(Value::as_str) {
        let row = sqlx::query(
            "SELECT b.factory_project_id, b.board, b.revision::bigint AS revision, \
             (SELECT s.source_type FROM factory_work_item_sources s \
              WHERE s.org_id = b.org_id AND s.factory_project_id = b.factory_project_id \
                AND s.work_item_id = b.work_item_id \
              ORDER BY s.role IS NOT DISTINCT FROM 'attached', s.created_at, s.id LIMIT 1) AS source_type \
             FROM factory_board_items b \
             JOIN projects p ON p.org_id = b.org_id AND p.id::text = b.factory_project_id \
             WHERE b.org_id = $1 AND b.id = $2::uuid
               AND ($3::text IS NULL OR b.factory_project_id = $3)",
        )
        .bind(org)
        .bind(id)
        .bind(project)
        .fetch_optional(pool)
        .await?;
        let Some(row) = row else {
            return Ok(Outcome::NotFound);
        };
        let project: String = row.try_get("factory_project_id")?;
        let current: Option<String> = row.try_get("board")?;
        let source_type: Option<String> = row.try_get("source_type")?;
        if older_placement(current.as_deref(), source_type.as_deref()) {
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
            project,
            board: key,
            stages,
            stage,
            expected_revision: row.try_get("revision")?,
        })
    } else {
        None
    };
    let parent_patch = patch.get("parentWorkItemId");
    let relation_project = if parent_patch.is_some() && assignment.is_none() && project.is_none() {
        relation_scope(pool, org, id).await?
    } else {
        None
    };
    let scope = assignment
        .as_ref()
        .map(|assignment| assignment.project.as_str())
        .or(project)
        .or(relation_project.as_deref());
    let (_project_guard, mut tx) = if parent_patch.is_some() {
        let Some(project) = scope else {
            return Ok(Outcome::NotFound);
        };
        let (guard, tx) = work_item_parent::begin(pool, org, project).await?;
        (Some(guard), tx)
    } else {
        (None, pool.begin().await?)
    };
    let row = sqlx::query(
        "SELECT to_jsonb(b) AS board, b.work_item_id, b.factory_project_id, b.board AS board_kind \
         FROM factory_board_items b \
         JOIN projects p ON p.org_id = b.org_id AND p.id::text = b.factory_project_id \
         WHERE b.org_id = $1 AND b.id = $2::uuid
           AND ($3::text IS NULL OR b.factory_project_id = $3) FOR UPDATE OF b",
    )
    .bind(org)
    .bind(id)
    .bind(scope)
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
    let Some(mut work): Option<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(w) FROM factory_work_items w \
         WHERE w.id = $1::uuid AND w.org_id = $2 AND w.factory_project_id = $3 FOR UPDATE",
    )
    .bind(&work_item_id)
    .bind(org)
    .bind(&project)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(Outcome::NotFound);
    };
    if expected.is_some_and(|(card, item)| board["revision"] != card || work["revision"] != item) {
        return Ok(Outcome::RevisionConflict);
    }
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
    let review_in_use = if board_kind.as_deref() == Some("review") {
        older_review_in_use(&mut tx, org, &project).await?
    } else {
        false
    };
    let normalized = normalize_split_older_review(&mut board, review_in_use, primary_type);
    if assignment.is_none() && patch.contains_key("stages") {
        return Ok(Outcome::GovernedTransition);
    }
    let parent = parent_patch.and_then(Value::as_str);
    if let Some(parent) = parent {
        let Some(card_id) = board["id"].as_str() else {
            return Err(Error::InvalidState("board item has no id"));
        };
        match work_item_parent::validate(&mut tx, org, &project, card_id, parent).await? {
            Relation::Valid => {}
            Relation::Invalid(message) => return Ok(Outcome::InvalidRelation(message)),
        }
    }
    let incoming_metadata = patch.get("metadata");
    let mut source_patch = if let (Some(index), Some(metadata)) = (primary, incoming_metadata) {
        let Some(plan) = work_item_patch_source::plan(&board, &sources[index], metadata)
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
    let title_changed = text_changed(work.get("title"), patch.get("title"));
    let description_changed = text_changed(work.get("description"), supplied_description);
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
         WHERE b.org_id = $1 AND b.id = $2::uuid AND b.factory_project_id = $13 \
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
        .bind(&project)
        .fetch_one(&mut *tx)
        .await?
    } else {
        board
    };

    let item = if board["board"].as_str() == Some("review") {
        retained_review_card_wire(&board, &work, &sources)?
    } else {
        card_wire(&board, &work, &sources)?
    };
    let fields: Vec<_> = FIELDS
        .into_iter()
        .filter(|field| patch.contains_key(*field))
        .collect();
    let event = audit_write::Event {
        org,
        actor: org,
        project: project.as_str(),
        action: "factory.work_item.updated",
        targets: json!([{"type":"work_item", "id":item["id"], "name":item["title"]}]),
        metadata: json!({"fields":fields}),
    };
    audit_write::record_tx(&mut tx, event, headers).await?;
    if changed {
        bump_board_version(&mut *tx, org, &project).await?;
    }
    tx.commit().await?;
    Ok(Outcome::Updated {
        item,
        project,
        changed,
    })
}

fn older_placement(board: Option<&str>, source_type: Option<&str>) -> bool {
    board == Some("review") || (board.is_none() && source_type == Some("pull-request"))
}

pub(super) async fn older_review_in_use(
    conn: &mut PgConnection,
    org: &str,
    project: &str,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM factory_board_items b \
         CROSS JOIN LATERAL jsonb_array_elements_text(COALESCE(b.stages, '[]'::jsonb)) AS stage(value) \
         WHERE b.org_id = $1 AND b.factory_project_id = $2 AND b.board = 'review' \
           AND stage.value NOT IN ('done','canceled'))",
    )
    .bind(org)
    .bind(project)
    .fetch_one(conn)
    .await
}

pub(super) fn normalize_split_older_review(
    board: &mut Value,
    review_in_use: bool,
    primary_type: Option<&str>,
) -> bool {
    let board_kind = board["board"].as_str();
    if !older_placement(board_kind, primary_type) || review_in_use && board_kind == Some("review") {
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
    true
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
        Value::Object(incoming) => Some(Value::Object(merge_metadata(
            board.get("metadata").and_then(Value::as_object),
            Some(incoming),
        ))),
        _ => None,
    }
}

#[cfg(test)]
#[path = "work-item-patch-cutover-tests.rs"]
mod patch_cutover_tests;

#[cfg(test)]
mod tests {
    use std::error::Error;

    use super::*;
    use crate::fresh_schema::tests::Lab;
    use serde_json::json;

    const PROJECT: &str = "73000000-0000-4000-8000-0000000000a0";
    const BOARD: &str = "73000000-0000-4000-8000-000000000001";
    const WORK: &str = "73000000-0000-4000-8000-000000000002";
    const CARD: &str = "73000000-0000-4000-8000-000000000003";

    async fn seed(pool: &PgPool, sessions: &str) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at)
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

    #[tokio::test]
    #[ignore = "requires fresh disposable PostgreSQL"]
    async fn concurrent_edits_commit_once_and_check_both_revisions() -> Result<(), Box<dyn Error>> {
        let Some(lab) = Lab::open("patch_revision").await? else {
            return Ok(());
        };
        seed(&lab.pool, "{}").await?;
        let edit = |name: &'static str, version| {
            let pool = &lab.pool;
            async move {
                let mut fields = Map::new();
                fields.insert("title".into(), json!(name));
                patch(
                    pool,
                    "local",
                    "local",
                    None,
                    CARD,
                    &fields,
                    Some(version),
                    &HeaderMap::new(),
                )
                .await
            }
        };
        let (first, second) = tokio::join!(edit("A", (3, 3)), edit("B", (3, 3)));
        let winner = match (first?, second?) {
            (Outcome::Updated { changed: true, .. }, Outcome::RevisionConflict) => "A",
            (Outcome::RevisionConflict, Outcome::Updated { changed: true, .. }) => "B",
            _ => return Err("expected one update and one conflict".into()),
        };
        for version in [(3, 4), (4, 3)] {
            assert!(matches!(
                edit("stale", version).await?,
                Outcome::RevisionConflict
            ));
        }
        let persisted: (String, i64, i64) = sqlx::query_as(
            "SELECT w.title, b.revision::bigint, w.revision::bigint FROM factory_board_items b
             JOIN factory_work_items w ON w.id::text = b.work_item_id WHERE b.id = $1::uuid",
        )
        .bind(CARD)
        .fetch_one(&lab.pool)
        .await?;
        assert_eq!(persisted, (winner.to_owned(), 4, 4));
        lab.finish().await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn board_version_bump_failure_rolls_back_patch_and_retry_succeeds()
    -> Result<(), Box<dyn Error>> {
        let Some(lab) = Lab::open("patch_board_version_rollback").await? else {
            return Ok(());
        };
        seed(&lab.pool, "{}").await?;
        let before = durable_state(&lab.pool).await?;
        sqlx::query(
            "CREATE FUNCTION reject_patch_board_version() RETURNS trigger LANGUAGE plpgsql AS $$
             BEGIN RAISE EXCEPTION 'injected board-version failure'; END $$",
        )
        .execute(&lab.pool)
        .await?;
        sqlx::query(
            "CREATE TRIGGER reject_patch_board_version BEFORE INSERT OR UPDATE
             ON factory_board_versions FOR EACH ROW
             EXECUTE FUNCTION reject_patch_board_version()",
        )
        .execute(&lab.pool)
        .await?;
        let mut fields = Map::new();
        fields.insert("title".into(), json!("Failed attempt"));
        assert!(
            patch(
                &lab.pool,
                "local",
                "lewis",
                None,
                CARD,
                &fields,
                None,
                &HeaderMap::new()
            )
            .await
            .is_err()
        );
        assert_eq!(durable_state(&lab.pool).await?, before);
        sqlx::query("DROP TRIGGER reject_patch_board_version ON factory_board_versions")
            .execute(&lab.pool)
            .await?;
        sqlx::query("DROP FUNCTION reject_patch_board_version()")
            .execute(&lab.pool)
            .await?;

        fields.insert("title".into(), json!("Retried"));
        assert!(matches!(
            patch(
                &lab.pool,
                "local",
                "lewis",
                None,
                CARD,
                &fields,
                None,
                &HeaderMap::new(),
            )
            .await?,
            Outcome::Updated { changed: true, .. }
        ));
        let persisted: (String, i64, i64, i64) = sqlx::query_as(
            "SELECT w.title, b.revision::bigint, w.revision::bigint,
                    (SELECT count(*) FROM factory_board_versions v
                     WHERE v.org_id = b.org_id AND v.factory_project_id = b.factory_project_id)
             FROM factory_board_items b
             JOIN factory_work_items w ON w.id::text = b.work_item_id
             WHERE b.id = $1::uuid",
        )
        .bind(CARD)
        .fetch_one(&lab.pool)
        .await?;
        assert_eq!(persisted, ("Retried".to_owned(), 4, 4, 1));
        lab.finish().await
    }

    async fn patch_sessions(pool: &PgPool, sessions: Value) -> Result<Outcome, Box<dyn Error>> {
        let Value::Object(map) = json!({"sessions": sessions}) else {
            return Err("patch must be a JSON object".into());
        };
        Ok(patch(pool, "local", "lewis", None, CARD, &map, None, &HeaderMap::new()).await?)
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn sessions_patch_stamps_supplied_roles_and_keeps_others() -> Result<(), Box<dyn Error>> {
        let Some(lab) = Lab::open("patch_sessions_merge").await? else {
            return Ok(());
        };
        seed(&lab.pool, r#"{"dev":{"status":"old"},"qa":{"n":1}}"#).await?;
        let outcome = patch_sessions(&lab.pool, json!({"dev": {"status": "new"}})).await?;
        assert!(matches!(outcome, Outcome::Updated { changed: true, .. }));
        assert_eq!(
            stored_sessions(&lab.pool).await?,
            json!({"dev": {"status": "new", "startedBy": "lewis"}, "qa": {"n": 1}})
        );
        lab.finish().await
    }

    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn sessions_patch_merges_into_null_stored_sessions() -> Result<(), Box<dyn Error>> {
        let Some(lab) = Lab::open("patch_sessions_null").await? else {
            return Ok(());
        };
        seed(&lab.pool, "null").await?;
        let outcome = patch_sessions(&lab.pool, json!({"dev": {"status": "new"}})).await?;
        assert!(matches!(outcome, Outcome::Updated { changed: true, .. }));
        assert_eq!(
            stored_sessions(&lab.pool).await?,
            json!({"dev": {"status": "new", "startedBy": "lewis"}})
        );
        lab.finish().await
    }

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
    #[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn sessions_patch_with_non_object_is_invalid_and_writes_nothing()
    -> Result<(), Box<dyn Error>> {
        let Some(lab) = Lab::open("patch_sessions_invalid").await? else {
            return Ok(());
        };
        seed(&lab.pool, r#"{"dev":{"status":"old"}}"#).await?;
        let before = durable_state(&lab.pool).await?;
        let outcome = patch_sessions(&lab.pool, json!("x")).await?;
        assert!(matches!(outcome, Outcome::InvalidPatch));
        assert_eq!(durable_state(&lab.pool).await?, before);
        assert_eq!(
            stored_sessions(&lab.pool).await?,
            json!({"dev": {"status": "old"}})
        );
        lab.finish().await
    }
}
