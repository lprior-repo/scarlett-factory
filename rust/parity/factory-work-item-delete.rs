//! Local work-item deletion for Scarlett's dispatcher board engine.

use std::sync::Arc;

use axum::Extension;
use axum::extract::{Path, Request, State, rejection::PathRejection};
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::json;

use crate::original::{self, Original};

use super::factory_audit_write::{self, Event};
use super::factory_feed_events::Feed;
use super::factory_projects::is_uuid;
use super::factory_work_item_delete_store::{Outcome, delete};
use super::{ProjectReads, native_json};

const LOCAL: &str = "local";

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    Extension(feed): Extension<Arc<Feed>>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    // The outer request gate reproduces host/origin gating before dispatch (factory-router.rs:37-50; factory-request-gate.rs:271-297).
    if !matches!(original, Original::Disabled)
        || std::env::var("MASTRA_FACTORY_WORK_ITEM_SPLIT").is_ok_and(|mode| mode == "dry-run")
    {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path(id)) = path else {
        // The shipped delete route rejects an invalid work-item path as 404 (board-work-items.js:435-437).
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Work item not found"}),
            request.headers(),
        );
    };
    let headers = request.headers();
    let not_found = || {
        native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Work item not found"}),
            headers,
        )
    };
    if !is_uuid(&id) {
        return not_found();
    }
    match delete(&storage.pool, LOCAL, &id).await {
        Ok(Outcome::Deleted {
            id,
            title,
            project,
            other_projects,
            unfollowed,
        }) => {
            feed.touch(&project);
            for child_project in other_projects {
                feed.touch(&child_project);
            }
            if unfollowed {
                feed.touch(&project);
            }
            // Scarlett uses the dispatcher engine, which has no cardDeleted hook.
            let event = Event {
                org: LOCAL,
                actor: LOCAL,
                project: project.as_str(),
                action: "factory.work_item.deleted",
                targets: json!([{"type":"work_item", "id":id, "name":title}]),
                metadata: json!({}),
            };
            if let Err(error) = factory_audit_write::record(&storage.pool, event, headers).await {
                eprintln!("Native work-item deletion audit failed: {error}");
            }
            native_json(StatusCode::OK, json!({"ok":true}), headers)
        }
        Ok(Outcome::NotFound) => not_found(),
        Err(error) => {
            eprintln!("Native work-item deletion failed: {error}");
            let message = error
                .as_database_error()
                .map_or_else(|| error.to_string(), |db| db.message().to_owned());
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"internal_error", "message":message}),
                headers,
            )
        }
    }
}
