use axum::Extension;
use axum::body::to_bytes;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};

use crate::original::Original;

use super::factory_audit_write::{self, Event};
use super::factory_board_reads::{self, BoardRead, split_requires_original, stored_skill_problems};
use super::factory_board_shape_issues::{self, Shape};
use super::factory_boards::{
    BoardDefinition, WORK_BOARD_KEY, current_exit_tool, current_rule_group,
};
use super::factory_feed_events::bump_board_version;
use super::factory_intake_board_compile::valid_create_input;
use super::factory_intake_registry::{
    RegistryError, create_custom_board, insert_custom_board, lock_board_definition,
    registry_snapshot, replace_locked_board,
};
use super::factory_projects::is_uuid;
use super::factory_sandbox_env_read::project_exists;
use super::{ProjectReads, local_mutation_request, native_json};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 4_718_592;

pub(super) async fn handle(
    State(_original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let Ok(Path(project)) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error": "Project not found"}),
            request.headers(),
        );
    };
    if !local_mutation_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            request.headers(),
        );
    }
    let pool = &storage.pool;
    let missing = |headers| {
        native_json(
            StatusCode::NOT_FOUND,
            json!({"error": "Project not found"}),
            headers,
        )
    };
    if !is_uuid(&project) {
        return missing(request.headers());
    }
    match project_exists(pool, LOCAL, &project).await {
        Ok(true) => {}
        Ok(false) => return missing(request.headers()),
        Err(error) => return internal(error, request.headers()),
    }
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return native_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error":"Request body too large"}),
            headers,
        );
    };
    let text = String::from_utf8_lossy(&bytes);
    let input: Value = match serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)) {
        Ok(input) => input,
        Err(_) => {
            return refusal(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "Invalid JSON body.",
                headers,
            );
        }
    };
    if input["key"] == WORK_BOARD_KEY {
        return refusal(
            StatusCode::CONFLICT,
            "code_board",
            "Board \"work\" is defined in code and can't be created over here.",
            headers,
        );
    }
    match factory_board_shape_issues::check(&input) {
        Shape::Clean => {}
        Shape::Refused(message) => {
            return refusal(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_board",
                message,
                headers,
            );
        }
        Shape::Unported => {
            return refusal(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_board",
                "Invalid board definition.",
                headers,
            );
        }
    }
    if !valid_create_input(&input) {
        return refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_board",
            "Invalid board definition.",
            headers,
        );
    }
    let Ok(mut board) = serde_json::from_value::<BoardDefinition>(input) else {
        return refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_board",
            "Invalid board definition.",
            headers,
        );
    };
    for phase in &mut board.phases {
        let Ok(auto_start_when) = current_rule_group(std::mem::take(&mut phase.auto_start_when))
        else {
            return refusal(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_board",
                "Invalid board phase autoStartWhen rule.",
                headers,
            );
        };
        let Ok(exit_tool) = current_exit_tool(std::mem::take(&mut phase.exit_tool)) else {
            return refusal(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_board",
                "Invalid board phase exitTool configuration.",
                headers,
            );
        };
        phase.auto_start_when = auto_start_when;
        phase.exit_tool = exit_tool;
    }
    let problems = match stored_skill_problems(pool, LOCAL, &project, &board).await {
        Ok(problems) => problems,
        Err(error) => return internal(error, headers),
    };
    let unknown: Vec<_> = problems
        .into_iter()
        .filter(|problem| problem.contains("but no such skill exists"))
        .collect();
    if !unknown.is_empty() {
        return refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "unknown_skill",
            unknown.join(" "),
            headers,
        );
    }
    if split_requires_original() && board.key == "review" {
        return refusal(
            StatusCode::CONFLICT,
            "board_in_use",
            "Split migration is pending for the review board.",
            headers,
        );
    }
    match registry_snapshot(pool, LOCAL, &project).await {
        Ok(snapshot) if snapshot.prepared || board.key != "review" => {}
        Ok(_) => return internal("board registry not ready", headers),
        Err(error) => return internal(error, headers),
    };
    let created = if board.key == "review" {
        match take_review_key(pool, LOCAL, &project, LOCAL, &board).await {
            Ok(ReviewTake::Written) => true,
            Ok(ReviewTake::Exists) => false,
            Ok(ReviewTake::InUse(cards)) => {
                return native_json(StatusCode::CONFLICT, review_in_use_body(cards), headers);
            }
            Err(error) => return internal(error, headers),
        }
    } else {
        match create_custom_board(pool, LOCAL, &project, LOCAL, &board).await {
            Ok(created) => created,
            Err(error) => return internal(error, headers),
        }
    };
    if !created {
        return refusal(
            StatusCode::CONFLICT,
            "board_exists",
            format!("Board \"{}\" already exists in this project.", board.key),
            headers,
        );
    }
    let event = Event {
        org: LOCAL,
        actor: LOCAL,
        project: project.as_str(),
        action: "factory.board.created",
        targets: json!([{"type":"board","id":board.key,"name":board.name}]),
        metadata: json!({}),
    };
    if let Err(error) = factory_audit_write::record(pool, event, headers).await {
        eprintln!("Native board create audit failed: {error}");
    }
    match factory_board_reads::get(pool, LOCAL, &project, Some(&board.key)).await {
        Ok(BoardRead::Native(body)) => native_json(StatusCode::CREATED, body, headers),
        Ok(BoardRead::BoardNotFound(body)) => native_json(StatusCode::NOT_FOUND, body, headers),
        Ok(BoardRead::ProjectNotFound) => internal("project not found after board create", headers),
        Err(error) => internal(error, headers),
    }
}

fn refusal(
    status: StatusCode,
    code: &str,
    message: impl AsRef<str>,
    headers: &HeaderMap,
) -> Response {
    native_json(
        status,
        json!({"error":code,"message":message.as_ref()}),
        headers,
    )
}

fn internal(error: impl std::fmt::Display, headers: &HeaderMap) -> Response {
    eprintln!("Native board create failed: {error}");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"Internal server error"}),
        headers,
    )
}

const OPEN_REVIEW_CARDS_SQL: &str = "WITH review_rows AS (SELECT b.id, b.stages FROM factory_board_items b \
     WHERE b.org_id = $1 AND b.factory_project_id = $2 AND b.board = 'review' FOR UPDATE) \
     SELECT count(*) FILTER (WHERE EXISTS (SELECT 1 FROM jsonb_array_elements_text(to_jsonb(b.stages)) AS s(stage) \
                 WHERE s.stage NOT IN ('done', 'canceled') OR s.stage IS NULL)), \
     COALESCE(array_agg(b.id::text), ARRAY[]::text[]) FROM review_rows b";

pub(super) struct LockedReviewRows {
    pub(super) open: i64,
    pub(super) ids: Vec<String>,
}

pub(super) async fn open_review_cards(
    connection: &mut sqlx::PgConnection,
    org: &str,
    project: &str,
) -> Result<LockedReviewRows, sqlx::Error> {
    let (open, ids): (i64, Vec<String>) = sqlx::query_as(OPEN_REVIEW_CARDS_SQL)
        .bind(org)
        .bind(project)
        .fetch_one(connection)
        .await?;
    Ok(LockedReviewRows { open, ids })
}

const RELEASE_REVIEW_ROWS_SQL: &str = "UPDATE factory_board_items SET board = 'work', \
     stages = COALESCE((SELECT jsonb_agg(CASE WHEN s.stage = to_jsonb('review'::text) \
         THEN to_jsonb('pr-review'::text) ELSE s.stage END ORDER BY s.ord) \
       FROM jsonb_array_elements(stages) WITH ORDINALITY AS s(stage, ord)), '[]'::jsonb), \
     stage_history = COALESCE((SELECT jsonb_agg(CASE WHEN h.entry->>'stage' = 'review' \
         THEN jsonb_set(h.entry, '{stage}', to_jsonb('pr-review'::text)) ELSE h.entry END \
         ORDER BY h.ord) \
       FROM jsonb_array_elements(stage_history) WITH ORDINALITY AS h(entry, ord)), '[]'::jsonb) \
     WHERE org_id = $1 AND factory_project_id = $2 AND board = 'review' AND id::text = ANY($3)";

pub(super) async fn release_review_rows(
    connection: &mut sqlx::PgConnection,
    org: &str,
    project: &str,
    locked: &[String],
) -> Result<u64, sqlx::Error> {
    let released = sqlx::query(RELEASE_REVIEW_ROWS_SQL)
        .bind(org)
        .bind(project)
        .bind(locked)
        .execute(connection)
        .await?;
    Ok(released.rows_affected())
}

enum ReviewTake {
    Written,
    Exists,
    InUse(i64),
}

async fn take_review_key(
    pool: &sqlx::PgPool,
    org: &str,
    project: &str,
    actor: &str,
    board: &BoardDefinition,
) -> Result<ReviewTake, RegistryError> {
    let mut tx = pool.begin().await?;
    let outcome = match lock_board_definition(&mut tx, org, project, &board.key).await? {
        Some(stored) if !stored.untouched_review() => return Ok(ReviewTake::Exists),
        stored => stored,
    };
    let locked = open_review_cards(&mut tx, org, project).await?;
    if locked.open > 0 {
        return Ok(ReviewTake::InUse(locked.open));
    }
    if release_review_rows(&mut tx, org, project, &locked.ids).await? > 0 {
        bump_board_version(&mut *tx, org, project).await?;
    }
    let written = match outcome {
        None => insert_custom_board(&mut tx, org, project, actor, board).await?,
        Some(_) => {
            replace_locked_board(&mut tx, org, project, actor, board).await?;
            true
        }
    };
    tx.commit().await?;
    Ok(if written {
        ReviewTake::Written
    } else {
        ReviewTake::Exists
    })
}

pub(super) fn review_in_use_body(cards: i64) -> Value {
    let (count, verb) = if cards == 1 {
        ("card", "it")
    } else {
        ("cards", "them")
    };
    let message = format!(
        "The retired Review board still has {cards} open {count}; move or finish {verb} before a board takes the key \"review\"."
    );
    json!({"error":"board_in_use","message":message,"cards":cards})
}
