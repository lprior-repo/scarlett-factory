use std::path::Path as FilePath;

use axum::Extension;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, Request};
use axum::http::StatusCode;
use axum::response::Response;
use scarlett_core::goals::GoalsReport;
use scarlett_runtime::goals::{GOALS_FILE_ENV, GoalReadError, report};
use serde_json::json;

use super::{ProjectReads, native_json};

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let headers = request.headers();
    let missing = || {
        native_json(
            StatusCode::NOT_FOUND,
            json!({ "error": "Project not found" }),
            headers,
        )
    };
    let Ok(Path(id)) = path else {
        return missing();
    };
    if !super::factory_projects::is_uuid(&id) {
        return missing();
    }
    let id = id.to_ascii_lowercase();
    let known = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE org_id = 'local' AND id = $1::uuid)",
    )
    .bind(&id)
    .fetch_one(&storage.pool)
    .await;
    let goals = match known {
        Ok(false) => return missing(),
        Ok(true) => match std::env::var_os(GOALS_FILE_ENV) {
            Some(file) => report(&storage.pool, FilePath::new(&file), "local", &id).await,
            None => Ok(GoalsReport::default()),
        },
        Err(error) => Err(GoalReadError::Store(error)),
    };
    match goals {
        Ok(goals) => native_json(StatusCode::OK, json!(goals), headers),
        Err(error) => {
            tracing::warn!(project = %id, reason = ?error, "goals could not be reported");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "goals_unavailable", "message": error.to_string() }),
                headers,
            )
        }
    }
}
