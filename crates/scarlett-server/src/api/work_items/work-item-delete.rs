use std::sync::Arc;

use axum::Extension;
use axum::extract::{Path, Request, rejection::PathRejection};
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::json;

use super::feed_events::Feed;
use super::projects::is_uuid;
use super::work_item_delete_store::{Error as DeleteError, Outcome, delete};
use super::{ProjectReads, native_json};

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
    let (auth, project, parts, _) = match super::request_auth::card_mutation_auth(&storage.pool, request).await {
        Ok(scope) => scope,
        Err(error) => return error.encode_agent_api(),
    };
    let headers = &parts.headers;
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
    match delete(&storage.pool, &auth.org_id, project.as_deref(), &id, headers).await {
        Ok(Outcome::Deleted {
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
            native_json(StatusCode::OK, json!({"ok":true}), headers)
        }
        Ok(Outcome::NotFound) => not_found(),
        Err(error) => {
            let message = match error {
                DeleteError::Sql(error) => {
                    tracing::error!("Native work-item deletion failed: {error}");
                    error
                        .as_database_error()
                        .map_or_else(|| error.to_string(), |db| db.message().to_owned())
                }
                DeleteError::Audit(error) => {
                    tracing::error!("Native work-item deletion audit failed: {error}");
                    "Could not record work-item deletion audit".to_owned()
                }
            };
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"internal_error", "message":message}),
                headers,
            )
        }
    }
}

#[cfg(test)]
#[path = "work-item-delete-mounted-tests.rs"]
mod mounted_tests;
