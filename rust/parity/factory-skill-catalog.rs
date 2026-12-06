//! Read the configured skill mount and, for a local project, its persisted overrides.

use axum::Extension;
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::original::{self, Original};

use super::factory_attention_receipts::project_exists;
use super::factory_projects::is_uuid;
use super::factory_skill_originals::{discover_originals, resolve_local_root};
use super::factory_skill_overrides_read::{self as overrides, UnsupportedFrontmatter};
use super::factory_skill_yaml;
use super::{ProjectReads, native_json, plain_loopback_request, query_pairs};

const ORG: &str = "local";

#[derive(Debug, thiserror::Error)]
enum CatalogError {
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
    #[error(transparent)]
    Disk(#[from] std::io::Error),
    #[error(transparent)]
    Join(#[from] tokio::task::JoinError),
    #[error(transparent)]
    Frontmatter(#[from] UnsupportedFrontmatter),
}

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    request: Request,
) -> Response {
    if request.method() != Method::GET || !plain_loopback_request(&request) {
        return original::proxy(State(original), request).await;
    }
    let Some(query) = query_pairs(&request) else {
        // skills.js:147-154 returns this validation failure as HTTP 400.
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_request", "message":"Invalid project id."}),
            request.headers(),
        );
    };
    let project = query
        .iter()
        .find_map(|(key, value)| (key == "projectId").then_some(value.as_ref()));
    let (status, body) = if project.is_some_and(|id| !is_uuid(id)) {
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_request", "message":"Invalid project id."}),
        )
    } else {
        match read_catalog(&storage.pool, project).await {
            Ok(Some(body)) => (StatusCode::OK, body),
            Ok(None) => (StatusCode::NOT_FOUND, json!({"error":"Project not found"})),
            Err(error) => {
                eprintln!("Native skill catalog failed: {error}");
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Internal Server Error"}),
                    request.headers(),
                );
            }
        }
    };
    native_json(status, body, request.headers())
}

async fn read_catalog(pool: &PgPool, project: Option<&str>) -> Result<Option<Value>, CatalogError> {
    let edits = if let Some(project) = project {
        let mut conn = pool.acquire().await?;
        if !project_exists(&mut conn, ORG, project).await? {
            return Ok(None);
        }
        drop(conn);
        overrides::list_overrides(pool, ORG, project).await?
    } else {
        Vec::new()
    };
    let can_edit = project.map(|_| true);
    let body = tokio::task::spawn_blocking(move || -> Result<Value, CatalogError> {
        let cwd = std::env::current_dir()?;
        let root = resolve_local_root(&cwd);
        let records = discover_originals(root.as_deref(), &[])?;
        let originals: Vec<_> = records.iter().map(|record| record.as_original()).collect();
        let skills = overrides::catalog(&originals, &edits, &factory_skill_yaml::decode)?;
        Ok(overrides::response(skills, can_edit))
    })
    .await??;
    Ok(Some(body))
}
