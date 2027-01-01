use std::sync::Arc;

use axum::Extension;
use axum::body::to_bytes;
use axum::extract::{Path, Request, rejection::PathRejection};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use tokio::sync::Notify;

use super::factory_intake_board_compile::{CompiledBoard, compile, human_edges, identifier};
use super::factory_intake_registry::registry_snapshot;
use super::factory_js_text::{is_whitespace, parse_json_expected_revision};
use super::factory_projects::is_uuid;
use super::factory_scarlett_api_agent_controller::TurnRuntime;
use super::factory_work_item_reads::scoped_project_exists;
use super::factory_work_item_transition_store::supported_runner;
use super::factory_work_item_transition_store::{
    Allowance, Blocked, ManualMove, Move, Outcome, interruptible_manual, replay_fingerprint,
    request_fingerprint,
};
use super::{Feed, ProjectReads, native_json};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 4_718_592;

struct Input<'a> {
    board: &'a str,
    stage: &'a str,
    expected: i64,
    request_id: &'a str,
    cause: &'a str,
    reenter: bool,
}

fn parse(body: &Value) -> Option<Input<'_>> {
    let board = body.get("board")?.as_str()?;
    let stage = body.get("stage")?.as_str()?;
    let request_id = body.get("requestId")?.as_str()?.trim_matches(is_whitespace);
    let cause = body.get("cause")?.as_str()?.trim_matches(is_whitespace);
    if !identifier(board)
        || !identifier(stage)
        || !is_uuid(request_id)
        || cause.is_empty()
        || cause.chars().take(257).count() > 256
    {
        return None;
    }
    Some(Input {
        board,
        stage,
        expected: parse_json_expected_revision(body.get("expectedRevision")).ok()?,
        request_id,
        cause,
        reenter: body.get("reenter").and_then(Value::as_bool) == Some(true),
    })
}

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    Extension(feed): Extension<Arc<Feed>>,
    Extension(wake): Extension<Arc<Notify>>,
    Extension(turns): Extension<Arc<TurnRuntime>>,
    path: Result<Path<(String, String)>, PathRejection>,
    request: Request,
) -> Response {
    if !storage.native_features {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "factory_transition_unavailable",
            request.headers(),
        );
    }
    let Ok(Path((project, card))) = path else {
        return error(
            StatusCode::NOT_FOUND,
            "Work item not found",
            request.headers(),
        );
    };
    let pool = &storage.pool;
    let headers = request.headers();
    if !is_uuid(&project) {
        return error(StatusCode::NOT_FOUND, "Project not found", headers);
    }
    let mut connection = match pool.acquire().await {
        Ok(connection) => connection,
        Err(failure) => return internal(failure, headers),
    };
    match scoped_project_exists(&mut connection, LOCAL, &project).await {
        Ok(true) => {}
        Ok(false) => return error(StatusCode::NOT_FOUND, "Project not found", headers),
        Err(failure) => return internal(failure, headers),
    }
    drop(connection);
    if !is_uuid(&card) {
        return error(StatusCode::NOT_FOUND, "Work item not found", headers);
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
    let Ok(body) = serde_json::from_str::<Value>(text.strip_prefix('\u{feff}').unwrap_or(&text))
    else {
        return error(
            StatusCode::BAD_REQUEST,
            "invalid_transition_request",
            headers,
        );
    };
    let headers = parts.headers;
    let failure_headers = headers.clone();
    match tokio::spawn(async move {
        let Some(input) = parse(&body) else {
            return error(
                StatusCode::BAD_REQUEST,
                "invalid_transition_request",
                &headers,
            );
        };
        move_card(storage, feed, wake, turns, project, card, input, &headers).await
    })
    .await
    {
        Ok(response) => response,
        Err(failure) => internal(failure, &failure_headers),
    }
}

#[allow(clippy::too_many_arguments)]
async fn move_card(
    storage: ProjectReads,
    feed: Arc<Feed>,
    wake: Arc<Notify>,
    turns: Arc<TurnRuntime>,
    project: String,
    card: String,
    input: Input<'_>,
    headers: &HeaderMap,
) -> Response {
    let pool = &storage.pool;
    let identity = format!("human:{LOCAL}:{}", input.request_id);
    let fingerprint = request_fingerprint(
        LOCAL,
        &card,
        input.board,
        input.stage,
        input.expected,
        input.cause,
        input.reenter,
    );
    let previous = async {
        replay_fingerprint(
            &mut *pool.acquire().await?,
            LOCAL,
            &project,
            &identity,
            &fingerprint,
        )
        .await
    }
    .await;
    match previous {
        Ok(Some(Outcome::Replay(result))) => return respond(result, headers),
        Ok(Some(Outcome::Missing)) => {
            return error(StatusCode::NOT_FOUND, "Work item not found", headers);
        }
        Ok(Some(Outcome::ConflictingReplay)) => {
            return error(StatusCode::CONFLICT, "request_id_conflict", headers);
        }
        Ok(Some(_)) | Ok(None) => {}
        Err(failure) => return internal(failure, headers),
    }

    let unavailable = || {
        error(
            StatusCode::SERVICE_UNAVAILABLE,
            "factory_transition_unavailable",
            headers,
        )
    };
    let registry = match registry_snapshot(pool, LOCAL, &project).await {
        Ok(registry) => registry,
        Err(failure) => return internal(failure, headers),
    };
    if !registry.prepared
        || (registry.keeps_review_placements()
            && input.board != "work"
            && !registry.stored.iter().any(|board| board.key == input.board))
    {
        return unavailable();
    }
    let board = if input.board == "work" {
        registry.work.as_ref()
    } else {
        registry
            .stored
            .iter()
            .find(|board| board.key == input.board)
    };
    let Some(board) = board else {
        return unavailable();
    };
    let Some(compiled) = compile(&board.definition) else {
        return unavailable();
    };
    let phase_kind = |stage: &str| {
        compiled
            .phases
            .iter()
            .find_map(|(phase, kind)| (phase == stage).then_some(kind.as_str()))
    };
    let mode = match phase_kind(input.stage) {
        Some("working") => ManualMove::Working,
        Some("terminal") => ManualMove::Terminal,
        _ => ManualMove::Resting,
    };
    let runner = if matches!(mode, ManualMove::Working) {
        board.definition["phases"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|phase| phase["key"] == input.stage)
            .and_then(|phase| phase.get("runner"))
            .filter(|runner| !runner.is_null())
    } else {
        None
    };
    if let Some(runner) = runner {
        if !supported_runner(runner) {
            return unavailable();
        }
        match turns
            .project_has_model_configuration(&storage, &project)
            .await
        {
            Ok(true) => {}
            Ok(false) => {
                return native_json(
                    StatusCode::SERVICE_UNAVAILABLE,
                    json!({
                        "error": "factory_transition_unavailable",
                        "message": "This stage needs a model. Set up a factory model pack in Settings → Models, then try the move again."
                    }),
                    headers,
                );
            }
            Err(failure) => return internal(failure, headers),
        }
    }
    let request = Move {
        org: LOCAL,
        project: &project,
        actor: LOCAL,
        card: &card,
        board: input.board,
        board_id: board.id(),
        board_revision: board.revision,
        stage: input.stage,
        expected: input.expected,
        ingress: &identity,
        cause: input.cause,
        reenter: input.reenter,
        runner,
        headers: Some(headers),
    };
    match interruptible_manual(
        pool,
        &request,
        mode,
        &turns,
        std::time::Duration::from_secs(120),
        |from| {
            phase_kind(from).map(|_| {
                if allowed(&compiled, from, input.stage) {
                    Allowance::Allowed
                } else {
                    Allowance::Refused(refusal(&compiled, &board.definition, from, input.stage))
                }
            })
        },
    )
    .await
    {
        Ok(Outcome::Blocked(Blocked::RunActive)) => conflict(
            "work_item_run_active",
            "An agent run is open or starting for this work item. Choose Stop run on the work item, or wait for the run to finish, then move the work item.",
            headers,
        ),
        Ok(Outcome::OutsideContract | Outcome::Interrupt(_)) => conflict(
            "work_item_move_unavailable",
            "Factory could not move this work item by hand. Reload the board and try again. If it still fails, use Start work on the work item to run it in a working stage.",
            headers,
        ),
        Ok(Outcome::Missing) => error(StatusCode::NOT_FOUND, "Work item not found", headers),
        Ok(Outcome::Replay(result)) => respond(result, headers),
        Ok(Outcome::ConflictingReplay) => {
            error(StatusCode::CONFLICT, "request_id_conflict", headers)
        }
        Ok(Outcome::Evaluated {
            result,
            changed,
            queued,
            retired_bindings,
        }) => {
            for binding in retired_bindings {
                if !turns.abort_session_thread(&binding.session_id, &binding.thread_id)
                    && binding.has_open_run
                {
                    tracing::warn!(work_item_id = %card, session_id = %binding.session_id,
                        "Terminal move revoked the binding but could not abort its open run");
                }
            }
            if queued {
                wake.notify_one();
            }
            if changed || queued {
                feed.touch(&project);
            }
            respond(result, headers)
        }
        Err(failure) => internal(failure, headers),
    }
}

/// `move_targets` in scarlett-web/src/board.rs offers the same moves.
fn allowed(compiled: &CompiledBoard, from: &str, to: &str) -> bool {
    if from == to {
        return true;
    }
    let exits = human_edges(compiled, from).unwrap_or_default();
    let kind = |stage: &str| {
        compiled
            .phases
            .iter()
            .find_map(|(phase, kind)| (phase == stage).then_some(kind.as_str()))
    };
    let parks = |stage: &str| matches!(kind(stage), Some("resting" | "terminal"));
    // A person can always take a card out of a working phase, even when the board declares no way.
    exits.iter().any(|target| target == to)
        || (kind(from) == Some("working") && parks(to) && !exits.iter().any(|exit| parks(exit)))
}

pub(super) fn allows_destination(phase: &Value, to: &str) -> bool {
    match phase.get("nextPhases") {
        None | Some(Value::Null) => true,
        Some(Value::Array(next)) => next.iter().any(|candidate| candidate == to),
        Some(_) => false,
    }
}

fn refusal(compiled: &CompiledBoard, board: &Value, from: &str, to: &str) -> String {
    let mut declared: Vec<&str> = Vec::new();
    if let Some(exits) = human_edges(compiled, from) {
        for target in exits.iter().map(String::as_str) {
            if !declared.contains(&target) {
                declared.push(target);
            }
        }
    }
    let stages = if declared.is_empty() {
        format!("No next stage is declared from {from}.")
    } else {
        format!("Next stages declared from {from}: {}.", declared.join(", "))
    };
    let name = board
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    format!("The {name} board does not allow moving from {from} to {to}. {stages}")
}

fn respond(result: Value, headers: &HeaderMap) -> Response {
    let status = if result["status"] == "accepted" {
        StatusCode::OK
    } else if result["code"] == "stale" {
        StatusCode::CONFLICT
    } else {
        StatusCode::UNPROCESSABLE_ENTITY
    };
    native_json(status, json!({"result":result}), headers)
}

fn error(status: StatusCode, message: &str, headers: &HeaderMap) -> Response {
    native_json(status, json!({"error":message}), headers)
}

fn conflict(code: &str, message: &str, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::CONFLICT,
        json!({"error":code, "message":message}),
        headers,
    )
}

fn internal(failure: impl std::fmt::Display, headers: &HeaderMap) -> Response {
    tracing::error!("Native work-item transition failed: {failure}");
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Internal Server Error",
        headers,
    )
}
