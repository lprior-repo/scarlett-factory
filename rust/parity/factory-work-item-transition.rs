use std::sync::Arc;

use axum::Extension;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Request, State, rejection::PathRejection};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::sync::Notify;

use crate::original::{self, Original};

use super::factory_audit_write::{self, Event};
use super::factory_board_reads::split_requires_original;
use super::factory_feed_events::bump_board_version;
use super::factory_intake_board_compile::{compile, identifier};
use super::factory_intake_registry::registry_snapshot;
use super::factory_js_text::{is_whitespace, parse_json_expected_revision};
use super::factory_mastra_api_agent_controller::TurnRuntime;
use super::factory_projects::is_uuid;
use super::factory_work_item_reads::scoped_project_exists;
use super::factory_work_item_split_migration::copy_legacy_card;
use super::factory_work_item_transition_store::supported_runner;
use super::factory_work_item_transition_store::{Allowance, Move, Outcome, commit, replay};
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
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    Extension(feed): Extension<Arc<Feed>>,
    Extension(wake): Extension<Arc<Notify>>,
    Extension(turns): Extension<Arc<TurnRuntime>>,
    path: Result<Path<(String, String)>, PathRejection>,
    request: Request,
) -> Response {
    if !matches!(original, Original::Disabled) && !split_requires_original() {
        return original::proxy(State(original), request).await;
    }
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
    let body = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text));
    let Some(input) = body.as_ref().ok().and_then(parse) else {
        return error(
            StatusCode::BAD_REQUEST,
            "invalid_transition_request",
            headers,
        );
    };
    if !split_requires_original()
        && let Err(failure) =
            copy_legacy_card(pool, &storage.split_window, LOCAL, Some(&project), &card).await
    {
        return internal(failure, headers);
    }
    let identity = format!("human:{LOCAL}:{}", input.request_id);
    let previous =
        async { replay(&mut *pool.acquire().await?, LOCAL, &project, &identity).await }.await;
    match previous {
        Ok(Some(result)) => return respond(result, headers),
        Ok(None) => {}
        Err(failure) => return internal(failure, headers),
    }

    let fallback = |parts, bytes| {
        original::proxy(
            State(original),
            Request::from_parts(parts, Body::from(bytes)),
        )
    };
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
    let working_model_configured =
        if input.board == "work" && phase_kind(input.stage) == Some("working") {
            match turns
                .project_has_model_configuration(&storage, &project)
                .await
            {
                Ok(ready) => ready,
                Err(failure) => return internal(failure, headers),
            }
        } else {
            false
        };
    let is_resting = |stage: &str| phase_kind(stage) == Some("resting");
    let runner = match phase_kind(input.stage) {
        Some("working") if input.board == "work" && working_model_configured => {
            let Some(runner) = board.definition["phases"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|phase| phase["key"] == input.stage)
                .map(|phase| &phase["runner"])
                .filter(|runner| supported_runner(runner))
            else {
                return unavailable();
            };
            Some(runner)
        }
        Some("resting" | "terminal") | None => None,
        _ => return unavailable(),
    };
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
        runner,
    };
    match commit(pool, &request, |from| {
        phase_kind(from).map(|_| {
            if !is_resting(from) {
                Allowance::Outside
            } else if allowed(&board.definition, from, input.stage) {
                Allowance::Allowed
            } else {
                Allowance::Refused(refusal(&board.definition, from, input.stage))
            }
        })
    })
    .await
    {
        Ok(Outcome::OutsideContract) => fallback(parts, bytes).await,
        Ok(Outcome::Replay(result)) => respond(result, headers),
        Ok(Outcome::Rejected {
            result,
            from,
            title,
        }) => {
            audit(
                pool,
                &project,
                &input,
                Some(&from),
                Some(&title),
                &result,
                headers,
            )
            .await;
            respond(result, headers)
        }
        Ok(Outcome::Evaluated {
            result,
            from,
            title,
            changed,
            queued,
        }) => {
            let version = if changed {
                bump_board_version(pool, LOCAL, &project).await
            } else {
                Ok(())
            };
            if queued {
                wake.notify_one();
            }
            if let Err(failure) = version {
                return internal(failure, headers);
            }
            if changed || queued {
                feed.touch(&project);
            }
            audit(
                pool,
                &project,
                &input,
                from.as_deref(),
                title.as_deref(),
                &result,
                headers,
            )
            .await;
            respond(result, headers)
        }
        Err(failure) => internal(failure, headers),
    }
}

fn allowed(board: &Value, from: &str, to: &str) -> bool {
    if from == to {
        return true;
    }
    let phase = board["phases"]
        .as_array()
        .and_then(|phases| phases.iter().find(|p| p["key"] == from));
    phase.is_some_and(|phase| allows_destination(phase, to))
}

pub(super) fn allows_destination(phase: &Value, to: &str) -> bool {
    match phase.get("nextPhases") {
        None | Some(Value::Null) => true,
        Some(Value::Array(next)) => next.iter().any(|candidate| candidate == to),
        Some(_) => false,
    }
}

fn refusal(board: &Value, from: &str, to: &str) -> String {
    let mut declared: Vec<&str> = Vec::new();
    let phase = board["phases"]
        .as_array()
        .and_then(|phases| phases.iter().find(|p| p["key"] == from));
    for next in phase
        .and_then(|phase| phase["nextPhases"].as_array())
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if !declared.contains(&next) {
            declared.push(next);
        }
    }
    let stages = if declared.is_empty() {
        format!("No next stage is declared from {from}.")
    } else {
        format!("Next stages declared from {from}: {}.", declared.join(", "))
    };
    format!(
        "The {} board does not allow moving from {from} to {to}. {stages}",
        board["name"].as_str().unwrap_or_default()
    )
}

async fn audit(
    pool: &PgPool,
    project: &str,
    input: &Input<'_>,
    from: Option<&str>,
    title: Option<&str>,
    result: &Value,
    headers: &HeaderMap,
) {
    let Some(transition) = result["transitionId"].as_str() else {
        return;
    };
    let accepted = result["status"] == "accepted";
    if accepted && from.is_some_and(|from| result["stage"] == from) && !input.reenter {
        return;
    }
    let mut metadata = json!({"transitionId":transition, "ingressType":"human", "cause":input.cause,
        "configVersion":"factory-self-hosted-v1", "to":input.stage});
    if let Some(from) = from {
        metadata["from"] = json!(from);
    }
    if input.reenter {
        metadata["reenter"] = json!(true);
    }
    let action = if accepted {
        metadata["revision"] = result["revision"].clone();
        "factory.work_item.stage_moved"
    } else {
        metadata["code"] = result["code"].clone();
        metadata["reason"] = result["reason"].clone();
        "factory.work_item.transition_rejected"
    };
    let mut target = json!({"type":"work_item", "id":result["itemId"]});
    if let Some(title) = title {
        target["name"] = json!(title);
    }
    let event = Event {
        org: LOCAL,
        actor: LOCAL,
        project,
        action,
        targets: json!([target]),
        metadata,
    };
    if let Err(failure) =
        factory_audit_write::record_human_once(pool, event, transition, headers).await
    {
        eprintln!("Native work-item transition audit failed: {failure}");
    }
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

fn internal(failure: impl std::fmt::Display, headers: &HeaderMap) -> Response {
    eprintln!("Native work-item transition failed: {failure}");
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Internal Server Error",
        headers,
    )
}
