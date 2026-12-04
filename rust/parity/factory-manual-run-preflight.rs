//! Validate local run starts before handing accepted source sessions to the controller.

use axum::Extension;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Request, State, rejection::PathRejection};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::original::{self, Original};

use super::factory_js_text::is_whitespace;
use super::factory_projects::is_uuid;
use super::factory_work_item_patch_input::parse_create;
use super::factory_work_item_reads::scoped_project_exists;
use super::{ProjectReads, local_mutation_request, native_json};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 4_718_592;

// A session ID selects the provider before project links do. Only the
// connection's provider is checked during lookup; membership comes afterward.
const SOURCE_REFUSAL: &str = "
    WITH session AS (
        SELECT s.org_id, s.user_id, c.factory_project_id,
            EXISTS (SELECT 1 FROM source_control_installations i
                WHERE i.id::text = c.installation_id AND i.org_id = $1
                    AND i.integration_id = c.integration_id)
            AND EXISTS (SELECT 1 FROM factory_projects p
                WHERE p.id::text = c.factory_project_id AND p.org_id = $1) AS owned_link
        FROM source_control_sessions s
        JOIN factory_project_repositories r ON r.id::text = s.project_repository_id
        JOIN factory_project_source_control_connections c ON c.id::text = r.connection_id
        WHERE s.session_id = $3 AND (c.integration_id = 'github' OR c.integration_id = ANY($4::text[]))
    )
    SELECT CASE WHEN EXISTS (SELECT 1 FROM session) THEN (
        SELECT CASE WHEN org_id IS DISTINCT FROM $1 OR user_id IS DISTINCT FROM $1
                THEN 'Factory session not found'
            WHEN NOT owned_link THEN 'Factory session repository not found'
            WHEN factory_project_id <> $2 THEN 'Factory session does not belong to this project'
            END FROM session
    ) ELSE (
        SELECT CASE count(DISTINCT c.integration_id)
            WHEN 0 THEN 'Factory source control storage is unavailable'
            WHEN 1 THEN 'Factory session not found'
            ELSE 'Factory project has repositories linked through multiple source-control providers.' END
        FROM factory_project_source_control_connections c
        JOIN source_control_installations i ON i.id::text = c.installation_id
            AND i.org_id = $1 AND i.integration_id = c.integration_id
        WHERE c.factory_project_id = $2
            AND (c.integration_id = 'github' OR c.integration_id = ANY($4::text[]))
            AND EXISTS (SELECT 1 FROM factory_project_repositories r WHERE r.connection_id = c.id::text)
    ) END";

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if !local_mutation_request(&request)
        || !storage.native_features
        || !matches!(original, Original::Disabled)
        || std::env::var("MASTRA_FACTORY_WORK_ITEM_SPLIT").as_deref() == Ok("dry-run")
    {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path(project)) = path else {
        return original::proxy(State(original), request).await;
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
        Err(failure) => {
            eprintln!("Native run start project lookup failed: {failure}");
            return original::proxy(State(original), request).await;
        }
    }
    let (parts, body) = request.into_parts();
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Request body too large",
            &parts.headers,
        );
    };
    let text = String::from_utf8_lossy(&bytes);
    let Ok(body) = serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)) else {
        return error(
            StatusCode::BAD_REQUEST,
            "invalid_factory_start",
            &parts.headers,
        );
    };
    let Some(session) = parse_source_session_id(&body) else {
        return error(
            StatusCode::BAD_REQUEST,
            "invalid_factory_start",
            &parts.headers,
        );
    };
    let refusal = sqlx::query_scalar::<_, Option<String>>(SOURCE_REFUSAL)
        .bind(LOCAL)
        .bind(project)
        .bind(session)
        .bind(storage.integrations)
        .fetch_one(&storage.pool)
        .await;
    match refusal {
        Ok(Some(message)) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"internal_error","message":message}),
                &parts.headers,
            );
        }
        Err(failure) => eprintln!("Native run start source session lookup failed: {failure}"),
        Ok(None) => {}
    }
    original::proxy(
        State(original),
        Request::from_parts(parts, Body::from(bytes)),
    )
    .await
}

async fn project_exists(pool: &PgPool, project: &str) -> Result<bool, sqlx::Error> {
    if !is_uuid(project) {
        return Ok(false);
    }
    let mut connection = pool.acquire().await?;
    scoped_project_exists(&mut connection, LOCAL, project).await
}

fn parse_source_session_id(body: &Value) -> Option<&str> {
    let session = trimmed_uuid(body.get("sessionId")?)?;
    bounded_trimmed(body.get("threadTitle")?, 512)?;
    trimmed_uuid(body.get("kickoffKey")?)?;
    let work_item = body.get("workItem")?;
    trimmed_uuid(work_item.get("id")?)?;
    bounded_trimmed(work_item.get("role")?, 32)?;
    parse_create(work_item.get("input")?)?;
    Some(session)
}

fn trimmed_uuid(value: &Value) -> Option<&str> {
    let value = value.as_str()?.trim_matches(is_whitespace);
    is_uuid(value).then_some(value)
}

fn bounded_trimmed(value: &Value, max: usize) -> Option<()> {
    let value = value.as_str()?.trim_matches(is_whitespace);
    (!value.is_empty() && value.chars().take(max + 1).count() <= max).then_some(())
}

fn error(status: StatusCode, message: &str, headers: &HeaderMap) -> Response {
    native_json(status, json!({"error":message}), headers)
}
