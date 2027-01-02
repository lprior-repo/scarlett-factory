use std::sync::Arc;

use axum::Extension;
use axum::body::to_bytes;
use axum::extract::{Path, Request, rejection::PathRejection};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use scarlett_core::board_engine::card_facts::card_rule_facts;
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use super::factory_audit_write::{self, Event};
use super::factory_feed_events::Feed;
use super::factory_intake_bootstrap::ensure as ensure_intake_routes;
use super::factory_intake_order_compare::{
    ArrivalBoard, PhaseKind, match_order, match_route_list, no_match_reason,
};
use super::factory_intake_order_routes::routes as intake_routes;
use super::factory_intake_order_store::{read_order, uses_intake_order};
use super::factory_intake_registry::registry_snapshot;
use super::factory_metrics_storage::{MetricsStorageError, require_seeded_work_among_boards};
use super::factory_projects::is_uuid;
use super::factory_work_item_create_source::Issue;
use super::factory_work_item_create_store::{
    BoardEntry, Error as CreateError, Filing, Opened, file_work_card,
};
use super::factory_work_item_patch_input::parse_create;
use super::factory_work_item_reads::scoped_project_exists;
use super::{ProjectReads, native_json};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 4_718_592;

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    Extension(feed): Extension<Arc<Feed>>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let Ok(Path(project)) = path else {
        return error(
            StatusCode::NOT_FOUND,
            "Project not found",
            request.headers(),
        );
    };
    match project_exists(&storage.pool, &project).await {
        Ok(true) => {}
        Ok(false) => {
            return error(
                StatusCode::NOT_FOUND,
                "Project not found",
                request.headers(),
            );
        }
        Err(failure) => return internal(failure, request.headers()),
    }
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Request body too large",
            headers,
        );
    };
    let text = String::from_utf8_lossy(&bytes);
    let Ok(body) = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)) else {
        return error(StatusCode::BAD_REQUEST, "Invalid JSON body", headers);
    };
    let Some(input) = parse_create(&body) else {
        return error(StatusCode::BAD_REQUEST, "invalid_work_item", headers);
    };
    let registry = match registry_snapshot(&storage.pool, LOCAL, &project).await {
        Ok(registry) => registry,
        Err(failure) => return internal(failure, headers),
    };
    let can_file = registry.prepared;
    let review_target_available = registry.review_target_available();
    let boards = registry.compile();
    let explicit_board = input.get("board").and_then(Value::as_str);
    let (board_key, route_id, route_phase) = if let Some(board_key) = explicit_board {
        (board_key.to_owned(), None, None)
    } else {
        let arrivals = boards
            .iter()
            .map(|board| board.arrival.clone())
            .collect::<Vec<_>>();
        match resolve_implicit_board(&storage.pool, &project, &arrivals, &input).await {
            Ok(ImplicitBoard::Placed {
                board,
                route_id,
                phase,
            }) => {
                if board == "review" && !review_target_available {
                    return native_json(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        json!({"error":"invalid_board", "message":"Board 'review' is not installed."}),
                        headers,
                    );
                }
                if input.get("stages").is_some() {
                    (board, None, None)
                } else {
                    (board, route_id, phase)
                }
            }
            Ok(ImplicitBoard::NotRouted(reason)) => {
                return native_json(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    json!({
                        "error":"intake_board_required",
                        "message":format!("{reason} Pick the board to file it on.")
                    }),
                    headers,
                );
            }
            Err(failure) => return internal(failure, headers),
        }
    };
    let Some(board) = boards.iter().find(|board| {
        board.arrival.id == board_key && !(board_key == "review" && !review_target_available)
    }) else {
        return native_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({"error":"invalid_board", "message":format!("Board '{board_key}' is not installed.")}),
            headers,
        );
    };
    let initial = &board.arrival.initial_phase;
    if route_phase.as_deref().is_some_and(|phase| phase != initial) {
        return unavailable(headers);
    }
    let entry = BoardEntry {
        key: &board_key,
        initial,
    };
    if let Some(stages) = input.get("stages").and_then(Value::as_array)
        && (stages.len() != 1 || stages[0] != *initial)
    {
        return native_json(
            StatusCode::CONFLICT,
            json!({"error":"governed_transition_required", "message":format!(
                "New work items must enter through the '{initial}' phase of board '{board_key}'."
            )}),
            headers,
        );
    }
    if !can_file
        || board.arrival.phase_kinds.get(initial) != Some(&PhaseKind::Resting)
        || input.get("externalSource").is_some_and(|source| {
            !source.is_null() && (board_key != "work" || Issue::parse(source).is_none())
        })
    {
        return unavailable(headers);
    }
    let ready = async {
        let mut connection = storage
            .pool
            .acquire()
            .await
            .map_err(|failure| failure.to_string())?;
        match require_seeded_work_among_boards(&mut *connection, LOCAL, &project).await {
            Ok(()) => Ok(true),
            Err(MetricsStorageError::UnsupportedBoard) => Ok(false),
            Err(failure) => Err(failure.to_string()),
        }
    }
    .await;
    match ready {
        Ok(true) => {}
        Ok(false) => return unavailable(headers),
        Err(failure) => return internal(failure, headers),
    }
    match write_card(
        &storage.pool,
        &project,
        entry,
        route_id.as_deref(),
        &input,
    )
    .await
    {
        Ok(WriteOutcome::OutsideContract) => unavailable(headers),
        Ok(WriteOutcome::InvalidParent(message)) => native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_work_item_relation", "message": message}),
            headers,
        ),
        Ok(WriteOutcome::Rejected) => native_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({"status":"rejected", "code":"invalid_transition", "reason":"Work item not found."}),
            headers,
        ),
        Ok(WriteOutcome::Reused { item, fields }) => {
            feed.touch(&project);
            audit(
                &storage.pool,
                &project,
                &item,
                "factory.work_item.updated",
                json!({"fields":fields}),
                headers,
            )
            .await;
            native_json(StatusCode::OK, json!({"workItem":item}), headers)
        }
        Ok(WriteOutcome::Created(item)) => {
            feed.touch(&project);
            audit(
                &storage.pool,
                &project,
                &item,
                "factory.work_item.created",
                json!({"externalSource":item["externalSource"], "stages":item["stages"]}),
                headers,
            )
            .await;
            native_json(StatusCode::OK, json!({"workItem":item}), headers)
        }
        Err(failure) => internal(failure, headers),
    }
}

enum WriteOutcome {
    Created(Value),
    Reused { item: Value, fields: Vec<String> },
    OutsideContract,
    InvalidParent(&'static str),
    Rejected,
}

async fn write_card(
    pool: &PgPool,
    project: &str,
    entry: BoardEntry<'_>,
    route_id: Option<&str>,
    input: &Map<String, Value>,
) -> Result<WriteOutcome, CreateError> {
    const ATTEMPTS: usize = 3;
    let mut attempt = 1;
    loop {
        let result = write_card_once(pool, project, entry, route_id, input.clone()).await;
        let retry = attempt < ATTEMPTS
            && matches!(
                &result,
                Err(CreateError::Database(error))
                    if error
                        .as_database_error()
                        .and_then(|database| database.code())
                        .is_some_and(|code| code == "40001")
            );
        if !retry {
            return result;
        }
        attempt += 1;
    }
}

async fn write_card_once(
    pool: &PgPool,
    project: &str,
    entry: BoardEntry<'_>,
    route_id: Option<&str>,
    input: Map<String, Value>,
) -> Result<WriteOutcome, CreateError> {
    let (written, mut filing) = match file_work_card(pool, LOCAL, LOCAL, project, entry, input).await? {
        Opened::Filing(written, filing) => (written, filing),
        Opened::OutsideContract => return Ok(WriteOutcome::OutsideContract),
        Opened::InvalidParent(message) => return Ok(WriteOutcome::InvalidParent(message)),
    };
    if let (Some(route_id), Filing::New(item)) = (route_id, &written) {
        filing
            .stamp_intake_route(LOCAL, project, item, route_id)
            .await?;
    }
    filing.bump_board_version(LOCAL, project).await?;
    match written {
        Filing::New(id) => match filing.enter_work_item(LOCAL, project, &id, entry).await? {
            Some(item) => {
                filing.commit().await?;
                Ok(WriteOutcome::Created(item))
            }
            None => Ok(WriteOutcome::Rejected),
        },
        Filing::Reused { item, fields } => {
            filing.commit().await?;
            Ok(WriteOutcome::Reused { item, fields })
        }
    }
}

enum ImplicitBoard {
    Placed {
        board: String,
        route_id: Option<String>,
        phase: Option<String>,
    },
    NotRouted(String),
}

async fn resolve_implicit_board(
    pool: &PgPool,
    project: &str,
    boards: &[ArrivalBoard],
    input: &Map<String, Value>,
) -> Result<ImplicitBoard, String> {
    ensure_intake_routes(pool, LOCAL, project)
        .await
        .map_err(|error| error.to_string())?;
    let rules = intake_routes(pool, LOCAL, project)
        .await
        .map_err(|error| error.to_string())?;
    let facts = create_facts(input)?;
    let registry_keys = boards
        .iter()
        .map(|board| board.id.clone())
        .collect::<Vec<_>>();
    let routed = if uses_intake_order(pool, LOCAL, project)
        .await
        .map_err(|error| error.to_string())?
    {
        let order = read_order(pool, LOCAL, project, &registry_keys)
            .await
            .map_err(|error| error.to_string())?;
        let checked = order
            .board_keys
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>();
        match match_order(&rules, &checked, boards, &facts) {
            Some((route, board)) => placed(route, board),
            None => ImplicitBoard::NotRouted(no_match_reason(&checked)),
        }
    } else if let Some((route, board)) = match_route_list(&rules, boards, &facts) {
        placed(route, board)
    } else if let Some(board) = boards
        .iter()
        .find(|board| board.id == "work")
        .or_else(|| boards.first())
    {
        ImplicitBoard::Placed {
            board: board.id.clone(),
            route_id: None,
            phase: None,
        }
    } else {
        ImplicitBoard::NotRouted("The project has no board to take it.".to_owned())
    };
    Ok(routed)
}

fn placed(
    route: &super::factory_intake_order_compare::ArrivalRule,
    board: &ArrivalBoard,
) -> ImplicitBoard {
    ImplicitBoard::Placed {
        board: board.id.clone(),
        route_id: Some(route.id.clone()),
        phase: route.target.phase_key.clone(),
    }
}

fn create_facts(input: &Map<String, Value>) -> Result<Map<String, Value>, String> {
    let mut card = Map::new();
    if let Some(title) = input.get("title") {
        card.insert("title".into(), title.clone());
    }
    for field in ["metadata", "externalSource"] {
        card.insert(
            field.into(),
            input.get(field).cloned().unwrap_or(Value::Null),
        );
    }
    card_rule_facts(&Value::Object(card)).map_err(|error| error.to_string())
}

async fn project_exists(pool: &PgPool, project: &str) -> Result<bool, sqlx::Error> {
    if !is_uuid(project) {
        return Ok(false);
    }
    let mut connection = pool.acquire().await?;
    scoped_project_exists(&mut connection, LOCAL, project).await
}

async fn audit(
    pool: &PgPool,
    project: &str,
    item: &Value,
    action: &str,
    metadata: Value,
    headers: &HeaderMap,
) {
    let event = Event {
        org: LOCAL,
        actor: LOCAL,
        project,
        action,
        targets: json!([{"type":"work_item", "id":item["id"], "name":item["title"]}]),
        metadata,
    };
    if let Err(failure) = factory_audit_write::record(pool, event, headers).await {
        tracing::error!("Native work-item creation audit failed: {failure}");
    }
}

fn unavailable(headers: &HeaderMap) -> Response {
    error(
        StatusCode::NOT_IMPLEMENTED,
        "native_route_unavailable",
        headers,
    )
}

fn error(status: StatusCode, error: &str, headers: &HeaderMap) -> Response {
    native_json(status, json!({"error":error}), headers)
}

fn internal(failure: impl std::fmt::Display, headers: &HeaderMap) -> Response {
    tracing::error!("Native work-item creation failed: {failure}");
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Internal Server Error",
        headers,
    )
}
