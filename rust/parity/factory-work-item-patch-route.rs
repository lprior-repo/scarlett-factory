//! Local work-item edits in the native-only Factory profile.

use std::sync::Arc;

use axum::Extension;
use axum::body::{Body, HttpBody, to_bytes};
use axum::extract::{Path, Request, State, rejection::PathRejection};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use crate::original::{self, Original};

use super::factory_audit_write;
use super::factory_feed_events::Feed;
use super::factory_projects::is_uuid;
use super::factory_work_item_patch_input::{FIELDS, parse};
use super::factory_work_item_patch_store::{Outcome, patch};
use super::{ProjectReads, native_json};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 4_718_592;

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    Extension(feed): Extension<Arc<Feed>>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    // The outer gate reproduces host/origin and method misses before dispatch (factory-router.rs:37-50; factory-request-gate.rs:271-297).
    if !matches!(original, Original::Disabled)
        || std::env::var("MASTRA_FACTORY_WORK_ITEM_SPLIT").is_ok_and(|mode| mode == "dry-run")
    {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path(id)) = path else {
        // The shipped update route rejects an invalid work-item path as 404 (board-work-items.js:373-379).
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Work item not found"}),
            request.headers(),
        );
    };
    let (parts, body) = request.into_parts();
    let reply = |status, error| native_json(status, json!({"error":error}), &parts.headers);
    let too_large = || reply(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large");
    if body
        .size_hint()
        .upper()
        .is_some_and(|n| n > BODY_LIMIT as u64)
    {
        return too_large();
    }
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return too_large();
    };
    if !is_uuid(&id) {
        return reply(StatusCode::NOT_FOUND, "Work item not found");
    }
    let text = String::from_utf8_lossy(&bytes);
    let Ok(input) = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)) else {
        return reply(StatusCode::BAD_REQUEST, "Invalid JSON body");
    };
    let Some(input) = parse(&input) else {
        return reply(StatusCode::BAD_REQUEST, "invalid_work_item_patch");
    };
    match patch(&storage.pool, LOCAL, LOCAL, &id, &input).await {
        Ok(Outcome::Updated {
            item,
            project,
            changed,
        }) => {
            if changed {
                feed.touch(&project);
            }
            audit(&storage.pool, &project, &item, &input, &parts.headers).await;
            native_json(StatusCode::OK, json!({"workItem":item}), &parts.headers)
        }
        Ok(Outcome::NotFound) => reply(StatusCode::NOT_FOUND, "Work item not found"),
        Ok(Outcome::BoardAlreadyAssigned) => reply(StatusCode::CONFLICT, "board_already_assigned"),
        Ok(Outcome::BoardNotInstalled) => reply(StatusCode::BAD_REQUEST, "board_not_installed"),
        Ok(Outcome::InvalidMigrationPhase) => {
            reply(StatusCode::BAD_REQUEST, "invalid_board_migration_phase")
        }
        Ok(Outcome::RevisionConflict) => reply(StatusCode::CONFLICT, "work_item_update_conflict"),
        Ok(Outcome::InvalidRelation(message)) => native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_work_item_relation","message":message}),
            &parts.headers,
        ),
        Ok(Outcome::GovernedTransition) => native_json(
            StatusCode::CONFLICT,
            json!({
                "error":"governed_transition_required",
                "message":"Use the Factory transition endpoint to move stages."
            }),
            &parts.headers,
        ),
        Ok(Outcome::Fallback) => {
            original::proxy(
                State(original),
                Request::from_parts(parts, Body::from(bytes)),
            )
            .await
        }
        Err(error) => {
            // An ambiguous commit result must not cause the same patch to execute twice.
            eprintln!("Native work-item patch failed: {error}");
            reply(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")
        }
    }
}

async fn audit(
    pool: &PgPool,
    project: &str,
    item: &Value,
    input: &Map<String, Value>,
    headers: &HeaderMap,
) {
    let fields: Vec<_> = FIELDS
        .into_iter()
        .filter(|field| input.contains_key(*field))
        .collect();
    let event = factory_audit_write::Event {
        org: LOCAL,
        actor: LOCAL,
        project,
        action: "factory.work_item.updated",
        targets: json!([{"type":"work_item", "id":item["id"], "name":item["title"]}]),
        metadata: json!({"fields":fields}),
    };
    if let Err(error) = factory_audit_write::record(pool, event, headers).await {
        eprintln!("Native work-item patch audit failed: {error}");
    }
}
