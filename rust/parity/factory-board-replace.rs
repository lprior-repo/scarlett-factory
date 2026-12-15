use axum::Extension;
use axum::body::to_bytes;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use serde_json::{Map, Value, json};
use sqlx::{PgConnection, PgPool};

use crate::original::Original;

use super::factory_audit_write::{self, Event};
use super::factory_board_create::{open_review_cards, release_review_rows, review_in_use_body};
use super::factory_board_reads::{self, BoardRead, split_requires_original, stored_skill_problems};
use super::factory_boards::{
    BoardDefinition, PhaseProjection, WORK_BOARD_KEY, current_exit_tool, current_rule_group,
    stored_next_phases, valid_board_key,
};
use super::factory_feed_events::bump_board_version;
use super::factory_intake_board_compile::{compile, phase_order_key, valid_create_input};
use super::factory_intake_board_migrations::{
    NEW_PROJECT_SEED_ACTOR, new_project_work_seed, work_seed,
};
use super::factory_intake_registry::{
    RegistryError, lock_board_definition, registry_snapshot, replace_locked_board,
};
use super::factory_intake_rules::project_not_found_body;
use super::factory_js_text::{json_type, parse_json_expected_revision};
use super::factory_projects::is_uuid;
use super::factory_sandbox_env_read::project_exists;
use super::{BoardPath, ProjectReads, local_mutation_request, native_json};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 4_718_592;

pub(super) async fn handle(
    State(_original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<BoardPath>, PathRejection>,
    request: Request,
) -> Response {
    let Ok(Path(BoardPath {
        id: project,
        board_key: Some(key),
    })) = path
    else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"board_not_found"}),
            request.headers(),
        );
    };
    if !local_mutation_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized"}),
            request.headers(),
        );
    }
    let pool = &storage.pool;
    let headers = request.headers();
    if !is_uuid(&project) {
        return native_json(StatusCode::NOT_FOUND, project_not_found_body(), headers);
    }
    match project_exists(pool, LOCAL, &project).await {
        Ok(true) => {}
        Ok(false) => return native_json(StatusCode::NOT_FOUND, project_not_found_body(), headers),
        Err(error) => return internal(&error, headers),
    }
    let reset = request.method() == Method::POST;
    if !valid_board_key(&key) {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"board_not_found"}),
            headers,
        );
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
    let input = match serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)) {
        Ok(input) => input,
        Err(_) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"invalid_request","message":"Invalid JSON body."}),
                headers,
            );
        }
    };
    let edit = if reset {
        let expected = match &input {
            Value::Object(fields) => parse_json_expected_revision(fields.get("expectedRevision")),
            value => Err(format!(
                "Invalid input: expected object, received {}",
                json_type(Some(value))
            )),
        };
        match expected {
            Ok(expected) => Edit::Reset(expected),
            Err(message) => {
                return native_json(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    json!({"error":"invalid_request","message":message}),
                    headers,
                );
            }
        }
    } else {
        match parse(input, &key) {
            PatchInput::Valid(board, expected) => Edit::Replace(board, expected),
            PatchInput::Unsupported => {
                return native_json(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    json!({"error":"invalid_board","message":"Invalid board definition."}),
                    headers,
                );
            }
            PatchInput::Issues(message) => {
                return native_json(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    json!({"error":"invalid_board","message":message}),
                    headers,
                );
            }
        }
    };
    if !reset && split_requires_original() && (key == "review" || key == WORK_BOARD_KEY) {
        return native_json(
            StatusCode::CONFLICT,
            json!({"error":"board_in_use","message":"Split migration is pending for this board."}),
            headers,
        );
    }
    match replace(pool, &project, &key, edit).await {
        Ok(Replacement::Refuse(status, body)) => return native_json(status, body, headers),
        Ok(Replacement::Unchanged) => {}
        Ok(Replacement::Written(name)) => {
            let event = Event {
                org: LOCAL,
                actor: LOCAL,
                project: project.as_str(),
                action: if reset {
                    "factory.board.reset"
                } else {
                    "factory.board.updated"
                },
                targets: json!([{"type":"board","id":key,"name":name}]),
                metadata: json!({}),
            };
            if let Err(error) = factory_audit_write::record(pool, event, headers).await {
                eprintln!("Native board edit audit failed: {error}");
            }
        }
        Err(error) => return internal(&error, headers),
    }
    match factory_board_reads::get(pool, LOCAL, &project, Some(&key)).await {
        Ok(BoardRead::Native(body)) => native_json(StatusCode::OK, body, headers),
        Ok(BoardRead::BoardNotFound(body)) => native_json(StatusCode::NOT_FOUND, body, headers),
        Ok(BoardRead::ProjectNotFound) => {
            internal_message("project not found after board edit", headers)
        }
        Err(error) => internal(&error, headers),
    }
}

enum PatchInput {
    Valid(BoardDefinition, i64),
    Issues(String),
    Unsupported,
}

fn parse(input: Value, key: &str) -> PatchInput {
    let Value::Object(mut fields) = input else {
        return PatchInput::Issues(format!(
            "Invalid input: expected object, received {}",
            json_type(Some(&input))
        ));
    };
    let mut issues = Vec::new();
    for (field, expected) in [
        ("name", "string"),
        ("description", "string"),
        ("phases", "array"),
    ] {
        let actual = json_type(fields.get(field));
        if actual != expected && !(field == "description" && matches!(actual, "undefined" | "null"))
        {
            issues.push(format!(
                "{field}: Invalid input: expected {expected}, received {actual}"
            ));
        }
    }
    let mut has_phases = false;
    if let Some(phases) = fields.get("phases").and_then(Value::as_array) {
        if phases.is_empty() {
            issues.push("phases: A board must define at least one phase.".to_owned());
        } else {
            has_phases = true;
        }
    }
    let revision = parse_json_expected_revision(fields.get("expectedRevision"));
    if let Err(message) = &revision {
        issues.push(message.clone());
    }
    fields.shift_remove("expectedRevision");
    let mut unknown = Vec::new();
    fields.retain(|field, _| {
        let known = matches!(field.as_str(), "name" | "description" | "phases");
        if !known {
            unknown.push(field.clone());
        }
        known
    });
    if !unknown.is_empty() {
        unknown.sort_by_key(|field| phase_order_key(field));
        let names = unknown
            .iter()
            .map(|field| format!("\"{field}\""))
            .collect::<Vec<_>>()
            .join(", ");
        let label = if unknown.len() == 1 { "key" } else { "keys" };
        issues.push(format!("Unrecognized {label}: {names}"));
    }
    fields.insert("key".to_owned(), Value::String(key.to_owned()));
    let input = Value::Object(fields);
    if has_phases && !valid_create_input(&input) {
        return PatchInput::Unsupported;
    }
    if !issues.is_empty() {
        return PatchInput::Issues(issues.join("; "));
    }
    let (Ok(expected), Ok(mut board)) =
        (revision, serde_json::from_value::<BoardDefinition>(input))
    else {
        return PatchInput::Unsupported;
    };
    for phase in &mut board.phases {
        let Ok(auto_start_when) = current_rule_group(std::mem::take(&mut phase.auto_start_when))
        else {
            return PatchInput::Unsupported;
        };
        let Ok(exit_tool) = current_exit_tool(std::mem::take(&mut phase.exit_tool)) else {
            return PatchInput::Unsupported;
        };
        phase.auto_start_when = auto_start_when;
        phase.exit_tool = exit_tool;
    }
    PatchInput::Valid(board, expected)
}

enum Edit {
    Replace(BoardDefinition, i64),
    Reset(i64),
}

enum Replacement {
    Unchanged,
    Written(String),
    Refuse(StatusCode, Value),
}

async fn replace(
    pool: &PgPool,
    project: &str,
    key: &str,
    edit: Edit,
) -> Result<Replacement, RegistryError> {
    if matches!(edit, Edit::Reset(_)) && key == WORK_BOARD_KEY {
        let snapshot = registry_snapshot(pool, LOCAL, project).await?;
        if !snapshot.prepared {
            return Err(RegistryError::StoredBoard {
                board: key.to_owned(),
                message: "board registry not ready".to_owned(),
            });
        }
        if snapshot.retired_review_in_use {
            return Ok(Replacement::Refuse(
                StatusCode::CONFLICT,
                json!({
                    "error":"board_in_use",
                    "message":"The retired Review board still has open cards; move or finish them before resetting the Work board.",
                }),
            ));
        }
    }
    let mut tx = pool.begin().await?;
    let Some(stored) = lock_board_definition(&mut tx, LOCAL, project, key).await? else {
        return Ok(Replacement::Refuse(
            StatusCode::NOT_FOUND,
            json!({"error":"board_not_found","message":format!("Board \"{key}\" does not exist.")}),
        ));
    };
    let (board, expected, reset) = match edit {
        Edit::Reset(expected) if key == WORK_BOARD_KEY => {
            let seed = if stored.created_by == NEW_PROJECT_SEED_ACTOR {
                new_project_work_seed()
            } else {
                work_seed()
            };
            let board = serde_json::from_value::<BoardDefinition>(seed).map_err(|error| {
                RegistryError::StoredBoard {
                    board: key.to_owned(),
                    message: error.to_string(),
                }
            })?;
            (board, expected, true)
        }
        Edit::Replace(board, expected) => {
            let unknown = stored_skill_problems(&mut *tx, LOCAL, project, &board)
                .await?
                .into_iter()
                .filter(|problem| problem.contains("but no such skill exists"))
                .collect::<Vec<_>>();
            if !unknown.is_empty() {
                return Ok(Replacement::Refuse(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    json!({"error":"unknown_skill","message":unknown.join(" ")}),
                ));
            }
            (board, expected, false)
        }
        Edit::Reset(_) => {
            return Ok(Replacement::Refuse(
                StatusCode::CONFLICT,
                json!({"error":"not_code_board","message":format!("Board \"{key}\" was created in this project and has no default to reset to.")}),
            ));
        }
    };
    let review_seed = stored.untouched_review();
    let revision = i64::from(stored.revision);
    let compiled_current = compile(&stored.definition).is_some();
    let current =
        serde_json::from_value::<BoardDefinition>(stored.definition).map_err(|error| {
            RegistryError::StoredBoard {
                board: key.to_owned(),
                message: error.to_string(),
            }
        })?;
    if !reset && compiled_current && revision == expected && same_definition(&current, &board) {
        return Ok(Replacement::Unchanged);
    }
    let takes_review_key = key == "review" && review_seed;
    if !takes_review_key
        && let Some(refusal) = phases_in_use(&mut tx, project, &current, &board).await?
    {
        return Ok(refusal);
    }
    if revision != expected {
        return Ok(Replacement::Refuse(
            StatusCode::CONFLICT,
            json!({"error":"revision_mismatch","message":format!("Board \"{}\" is at revision {revision}, not {expected}; reload it and try again.", board.key)}),
        ));
    }
    if takes_review_key {
        let locked = open_review_cards(&mut tx, LOCAL, project).await?;
        if locked.open > 0 {
            return Ok(Replacement::Refuse(
                StatusCode::CONFLICT,
                review_in_use_body(locked.open),
            ));
        }
        if release_review_rows(&mut tx, LOCAL, project, &locked.ids).await? > 0 {
            bump_board_version(&mut *tx, LOCAL, project).await?;
        }
    }
    replace_locked_board(&mut tx, LOCAL, project, LOCAL, &board).await?;
    tx.commit().await?;
    Ok(Replacement::Written(if reset {
        current.name
    } else {
        board.name
    }))
}

async fn phases_in_use(
    connection: &mut PgConnection,
    project: &str,
    current: &BoardDefinition,
    next: &BoardDefinition,
) -> Result<Option<Replacement>, sqlx::Error> {
    let mut changed = current
        .phases
        .iter()
        .filter(|phase| {
            !next
                .phases
                .iter()
                .any(|new| new.key == phase.key && new.kind == phase.kind)
        })
        .map(|phase| phase.key.as_str())
        .collect::<Vec<_>>();
    if changed.is_empty() {
        return Ok(None);
    }
    let unusable: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM factory_board_items b \
         LEFT JOIN factory_work_items w ON w.id::text = b.work_item_id \
             AND w.org_id = b.org_id AND w.factory_project_id = b.factory_project_id \
         WHERE b.org_id = $1 AND b.factory_project_id = $2 \
           AND (w.id IS NULL OR jsonb_typeof(b.stages) IS DISTINCT FROM 'array'))",
    )
    .bind(LOCAL)
    .bind(project)
    .fetch_one(&mut *connection)
    .await?;
    if unusable {
        return Ok(Some(Replacement::Refuse(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({
                "error":"internal_error",
                "message":"Board items contain orphaned or malformed stage data.",
            }),
        )));
    }
    let occupied: Vec<(String, i64)> = sqlx::query_as(
        "SELECT stage, count(DISTINCT b.id) FROM factory_board_items b \
         CROSS JOIN LATERAL jsonb_array_elements_text(b.stages) AS phases(stage) \
         WHERE b.org_id = $1 AND b.factory_project_id = $2 \
           AND (b.board = $3 OR ($3 = 'work' AND b.board IS NULL)) AND stage = ANY($4) \
         GROUP BY stage",
    )
    .bind(LOCAL)
    .bind(project)
    .bind(&current.key)
    .bind(&changed)
    .fetch_all(connection)
    .await?;
    if occupied.is_empty() {
        return Ok(None);
    }
    changed.sort_by_key(|key| phase_order_key(key));
    let mut phases = Map::new();
    let mut counts = Vec::new();
    for phase in changed {
        if let Some((_, count)) = occupied.iter().find(|(key, _)| key == phase) {
            counts.push(format!("\"{phase}\" ({count})"));
            phases.insert(phase.to_owned(), json!(count));
        }
    }
    Ok(Some(Replacement::Refuse(
        StatusCode::CONFLICT,
        json!({"error":"phase_in_use","message":format!("Cards sit in {}; move them before removing those phases or changing their kind.", counts.join(", ")),"phases":phases}),
    )))
}

fn same_definition(left: &BoardDefinition, right: &BoardDefinition) -> bool {
    if left.name != right.name
        || left.description != right.description
        || left.phases.len() != right.phases.len()
    {
        return false;
    }
    fn ordered(board: &BoardDefinition) -> Vec<&PhaseProjection> {
        let mut phases = board.phases.iter().collect::<Vec<_>>();
        if let Some((_, tail)) = phases.split_first_mut() {
            tail.sort_by_key(|phase| phase_order_key(&phase.key));
        }
        phases
    }
    ordered(left).into_iter().zip(ordered(right)).all(|(a, b)| {
        a.key == b.key
            && a.name == b.name
            && a.description == b.description
            && a.kind == b.kind
            && unique(&stored_next_phases(a, &left.phases))
                .eq(unique(&stored_next_phases(b, &right.phases)))
            && (a.kind != "working" || same_working_phase(a, b))
    })
}

fn unique<T: PartialEq>(values: &[T]) -> impl Iterator<Item = &T> {
    values
        .iter()
        .enumerate()
        .filter_map(|(index, value)| (!values[..index].contains(value)).then_some(value))
}

fn same_working_phase(a: &PhaseProjection, b: &PhaseProjection) -> bool {
    fn runner_context(phase: &PhaseProjection) -> &str {
        phase
            .runner
            .get("context")
            .and_then(Value::as_str)
            .unwrap_or("work")
    }
    let tool_approval = |phase: &PhaseProjection| {
        phase
            .exit_tool
            .get("autoApprove")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    runner_context(a) == runner_context(b)
        && ["skill", "instructions", "goal"]
            .iter()
            .all(|key| a.runner.get(key) == b.runner.get(key))
        && a.auto_start == b.auto_start
        && a.auto_start_when == b.auto_start_when
        && a.exit_tool.get("id") == b.exit_tool.get("id")
        && tool_approval(a) == tool_approval(b)
        && a.exit_tool.get("autoApproveWhen") == b.exit_tool.get("autoApproveWhen")
        && unique(a.tools.as_array().map_or(&[], Vec::as_slice))
            .eq(unique(b.tools.as_array().map_or(&[], Vec::as_slice)))
        && a.outcomes.as_array().into_iter().flatten().eq(b
            .outcomes
            .as_array()
            .into_iter()
            .flatten())
}

fn internal(error: &(dyn std::error::Error + 'static), headers: &HeaderMap) -> Response {
    let sql = error.downcast_ref::<sqlx::Error>().or_else(|| {
        if let Some(RegistryError::Database(error)) = error.downcast_ref::<RegistryError>() {
            return Some(error);
        }
        error.source()?.downcast_ref::<sqlx::Error>()
    });
    let message = sql
        .and_then(sqlx::Error::as_database_error)
        .map_or_else(|| error.to_string(), |error| error.message().to_owned());
    internal_message(&message, headers)
}

fn internal_message(message: &str, headers: &HeaderMap) -> Response {
    eprintln!("Native board edit failed: {message}");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"internal_error","message":message}),
        headers,
    )
}
