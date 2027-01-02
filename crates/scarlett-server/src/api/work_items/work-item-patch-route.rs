use std::sync::Arc;

use axum::Extension;
use axum::body::{HttpBody, to_bytes};
use axum::extract::{Path, Request, rejection::PathRejection};
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::json;

use super::feed_events::Feed;
use super::projects::is_uuid;
use super::work_item_patch_input::parse;
use super::work_item_patch_store::{Outcome, patch};
use super::{ProjectReads, native_json};

const BODY_LIMIT: usize = 4_718_592;

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    Extension(feed): Extension<Arc<Feed>>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let Ok(Path(id)) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Work item not found"}),
            request.headers(),
        );
    };
    let (auth, project, parts, body) = match super::request_auth::card_mutation_auth(&storage.pool, request).await {
        Ok(scope) => scope,
        Err(error) => return error.encode_agent_api(),
    };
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
    let expected = match parts.headers.get("x-factory-revision") {
        None => None,
        Some(header) => {
            let Some(pair) = header
                .to_str()
                .ok()
                .and_then(|s| s.split_once(':'))
                .and_then(|(card, work)| Some((card.parse().ok()?, work.parse().ok()?)))
            else {
                return reply(StatusCode::BAD_REQUEST, "invalid_work_item_revision");
            };
            Some(pair)
        }
    };
    match patch(
        &storage.pool,
        &auth.org_id,
        &auth.user_id,
        project.as_deref(),
        &id,
        &input,
        expected,
        &parts.headers,
    )
    .await
    {
        Ok(Outcome::Updated {
            item,
            project,
            changed,
        }) => {
            if changed {
                feed.touch(&project);
            }
            native_json(StatusCode::OK, json!({"workItem":item}), &parts.headers)
        }
        Ok(Outcome::NotFound) => reply(StatusCode::NOT_FOUND, "Work item not found"),
        Ok(Outcome::InvalidPatch) => reply(StatusCode::BAD_REQUEST, "invalid_work_item_patch"),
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
        Err(error) => {
            tracing::error!("Native work-item patch failed: {error}");
            reply(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")
        }
    }
}
