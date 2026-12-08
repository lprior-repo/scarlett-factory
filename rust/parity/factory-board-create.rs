//! Local POST of an ordinary stored board. Delegate unsupported inputs before taking the write.

use axum::Extension;
use axum::body::{Body, to_bytes};
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};

use crate::original::{self, Original};

use super::factory_audit_write::{self, Event};
use super::factory_board_reads::{self, BoardRead, split_requires_original, stored_skill_problems};
use super::factory_board_shape_issues::{self, Shape};
use super::factory_boards::{
    BoardDefinition, WORK_BOARD_KEY, current_exit_tool, current_rule_group,
};
use super::factory_intake_board_compile::valid_create_input;
use super::factory_intake_registry::{create_custom_board, registry_snapshot};
use super::factory_projects::is_uuid;
use super::factory_sandbox_env_read::project_exists;
use super::{ProjectReads, local_mutation_request, native_json};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 4_718_592;

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let Ok(Path(project)) = path else {
        return original::proxy(State(original), request).await;
    };
    if !storage.native_features
        || !matches!(original, Original::Disabled)
        || !local_mutation_request(&request)
    {
        return original::proxy(State(original), request).await;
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
        // BoardRoutes.#body catches every JSON parse error and returns this refusal (boards.js:47-55).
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
    let fallback = |parts, bytes| {
        original::proxy(
            State(original),
            Request::from_parts(parts, Body::from(bytes)),
        )
    };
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
        Shape::Unported => return fallback(parts, bytes).await,
    }
    if !valid_create_input(&input) {
        return fallback(parts, bytes).await;
    }
    let Ok(mut board) = serde_json::from_value::<BoardDefinition>(input) else {
        return fallback(parts, bytes).await;
    };
    for phase in &mut board.phases {
        let Ok(auto_start_when) = current_rule_group(std::mem::take(&mut phase.auto_start_when))
        else {
            return fallback(parts, bytes).await;
        };
        let Ok(exit_tool) = current_exit_tool(std::mem::take(&mut phase.exit_tool)) else {
            return fallback(parts, bytes).await;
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
    match split_requires_original(pool, LOCAL, &project).await {
        Ok(false) => {}
        Ok(true) => return fallback(parts, bytes).await,
        Err(error) => return internal(error, headers),
    }
    let snapshot = match registry_snapshot(pool, LOCAL, &project).await {
        Ok(snapshot) if snapshot.prepared => snapshot,
        Ok(_) => return fallback(parts, bytes).await,
        Err(error) => return internal(error, headers),
    };
    if board.key == "review" {
        // takeReviewKey runs only when no board of the project's own is stored under `review`
        // (board-writes.js:240-242); a stored own board is refused as board_exists instead.
        if snapshot
            .stored
            .iter()
            .any(|stored| stored.key == "review" && !stored.untouched_review())
        {
            return fallback(parts, bytes).await;
        }
        return match open_review_cards(pool, LOCAL, &project).await {
            Ok(0) => fallback(parts, bytes).await,
            Ok(cards) => review_in_use(cards, headers),
            Err(error) => internal(error, headers),
        };
    }
    // After this point, a storage failure may have occurred after the COMMIT reached Postgres.
    match create_custom_board(pool, LOCAL, &project, LOCAL, &board).await {
        Ok(true) => {}
        Ok(false) => {
            return refusal(
                StatusCode::CONFLICT,
                "board_exists",
                format!("Board \"{}\" already exists in this project.", board.key),
                headers,
            );
        }
        Err(error) => return internal(error, headers),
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
        Ok(board) => internal(
            format_args!("unexpected post-create detail: {board:?}"),
            headers,
        ),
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

const OPEN_REVIEW_CARDS_SQL: &str = "SELECT count(*) FROM factory_board_items b \
     WHERE b.org_id = $1 AND b.factory_project_id = $2 AND b.board = 'review' \
     AND EXISTS (SELECT 1 FROM jsonb_array_elements_text(to_jsonb(b.stages)) AS s(stage) \
                 WHERE s.stage NOT IN ('done', 'canceled') OR s.stage IS NULL)";

/// Open cards left on the retired Review board: the vendor counts placements whose stage is
/// not Done or Canceled, a null stage included (legacy-review.js:21-23, :83).
async fn open_review_cards(
    pool: &sqlx::PgPool,
    org: &str,
    project: &str,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(OPEN_REVIEW_CARDS_SQL)
        .bind(org)
        .bind(project)
        .fetch_one(pool)
        .await
}

fn review_in_use(cards: i64, headers: &HeaderMap) -> Response {
    let (count, verb) = if cards == 1 {
        ("card", "it")
    } else {
        ("cards", "them")
    };
    let message = format!(
        "The retired Review board still has {cards} open {count}; move or finish {verb} before a board takes the key \"review\"."
    );
    native_json(
        StatusCode::CONFLICT,
        json!({"error":"board_in_use","message":message,"cards":cards}),
        headers,
    )
}
