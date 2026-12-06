//! Native filing of local work directly into the Work board's Intake phase.

use std::sync::Arc;

use axum::Extension;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Request, State, rejection::PathRejection};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::original::{self, Original};

use super::factory_audit_write::{self, Event};
use super::factory_decision_list::stored_projection_ready;
use super::factory_feed_events::{Feed, bump_board_version};
use super::factory_intake_order_compare::PhaseKind;
use super::factory_intake_registry::registry_snapshot;
use super::factory_projects::is_uuid;
use super::factory_work_item_create_source::Issue;
use super::factory_work_item_create_store::{Filing, Placement, enter_work_intake, file_work_card};
use super::factory_work_item_patch_input::parse_create;
use super::factory_work_item_reads::scoped_project_exists;
use super::{ProjectReads, local_mutation_request, native_json};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 4_718_592;

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    Extension(feed): Extension<Arc<Feed>>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    // The outer request gate reproduces host/origin gating before dispatch (factory-router.rs:37-50; factory-request-gate.rs:271-297).
    if !matches!(original, Original::Disabled)
        || std::env::var("MASTRA_FACTORY_WORK_ITEM_SPLIT").as_deref() == Ok("dry-run")
    {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path(project)) = path else {
        // BoardWorkItemRoutes.#resolve rejects an invalid project path as 404 (board-work-items.js:116-121).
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
    let Some(board_key) = input.get("board").and_then(Value::as_str) else {
        // Implicit placement depends on the project's complete arrival rules.
        return original::proxy(
            State(original),
            Request::from_parts(parts, Body::from(bytes)),
        )
        .await;
    };
    let registry = match registry_snapshot(&storage.pool, LOCAL, &project).await {
        Ok(registry) => registry,
        Err(failure) => return internal(failure, headers),
    };
    let can_file = registry.prepared && !registry.keeps_review_placements();
    let boards = registry.compile();
    let Some(board) = boards.iter().find(|board| board.arrival.id == board_key) else {
        return native_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({"error":"invalid_board", "message":format!("Board '{board_key}' is not installed.")}),
            headers,
        );
    };
    let initial = &board.arrival.initial_phase;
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
        || board_key != "work"
        || initial != "intake"
        || board.arrival.phase_kinds.get(initial) != Some(&PhaseKind::Resting)
        || input
            .get("externalSource")
            .is_some_and(|source| !source.is_null() && Issue::parse(source).is_none())
    {
        return original::proxy(
            State(original),
            Request::from_parts(parts, Body::from(bytes)),
        )
        .await;
    }
    let ready = async {
        let mut connection = storage.pool.acquire().await?;
        stored_projection_ready(&mut connection, LOCAL, &project).await
    }
    .await;
    match ready {
        Ok(true) => {}
        Ok(false) => {
            return original::proxy(
                State(original),
                Request::from_parts(parts, Body::from(bytes)),
            )
            .await;
        }
        Err(failure) => return internal(failure, headers),
    }
    let written = match file_work_card(&storage.pool, LOCAL, LOCAL, &project, input).await {
        Ok(Placement::Written(written)) => written,
        Ok(Placement::OutsideContract) => {
            return original::proxy(
                State(original),
                Request::from_parts(parts, Body::from(bytes)),
            )
            .await;
        }
        Ok(Placement::InvalidParent(message)) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"invalid_work_item_relation", "message": message}),
                headers,
            );
        }
        Err(failure) => return internal(failure, headers),
    };
    if let Err(failure) = bump_board_version(&storage.pool, LOCAL, &project).await {
        return internal(failure, headers);
    }
    feed.touch(&project);
    let id = match written {
        Filing::New(id) => id,
        Filing::Reused { item, fields } => {
            audit(
                &storage.pool,
                &project,
                &item,
                "factory.work_item.updated",
                json!({"fields":fields}),
                headers,
            )
            .await;
            return native_json(StatusCode::OK, json!({"workItem":item}), headers);
        }
    };
    let item = match enter_work_intake(&storage.pool, LOCAL, &project, &id).await {
        Ok(Some(item)) => item,
        Ok(None) => {
            return native_json(
                StatusCode::UNPROCESSABLE_ENTITY,
                json!({"status":"rejected", "code":"invalid_transition", "reason":"Work item not found."}),
                headers,
            );
        }
        Err(failure) => return internal(failure, headers),
    };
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
        eprintln!("Native work-item creation audit failed: {failure}");
    }
}

fn error(status: StatusCode, error: &str, headers: &HeaderMap) -> Response {
    native_json(status, json!({"error":error}), headers)
}

fn internal(failure: impl std::fmt::Display, headers: &HeaderMap) -> Response {
    eprintln!("Native work-item creation failed: {failure}");
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Internal Server Error",
        headers,
    )
}
