//! Persist the sessionless project deletion branch in the cold local lab.

use axum::Extension;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::json;
use sqlx::PgPool;

use crate::original::{self, Original};

use super::{ProjectReads, add_cors, factory_projects::is_uuid, native_json};

const LOCAL: &str = "local";
const PROJECT_FOUND: &str =
    "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE org_id = $1 AND id = $2::uuid)";
const CONNECTIONS: &str = "\
    SELECT c.id::text AS id, i.id IS NOT NULL AS owned,
           EXISTS (SELECT 1 FROM factory_project_repositories pr
                   JOIN source_control_sessions s ON s.project_repository_id = pr.id::text
                   WHERE pr.connection_id = c.id::text) AS has_session
    FROM factory_project_source_control_connections c
    LEFT JOIN source_control_installations i ON i.id::text = c.installation_id
        AND i.org_id = $1 AND i.integration_id = c.integration_id
    WHERE c.factory_project_id = $2 AND c.integration_id = ANY($3::text[])
    ORDER BY array_position($3::text[], c.integration_id), c.created_at, c.id";

#[derive(sqlx::FromRow)]
struct Connection {
    id: String,
    owned: bool,
    has_session: bool,
}

enum Preflight {
    NotFound,
    Delegate,
    SessionRetirementUnavailable,
    Ready(Vec<Connection>),
}

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    // The shipped DELETE handler checks the project, retires sessions, then
    // removes connections and the project (projects.js:399-429). The cold
    // native adapter has no live session-retirement controller.
    // Shared request middleware resolves Host/Origin and unsupported methods.
    if !matches!(original, Original::Disabled)
        || std::env::var("SCARLETT_PARITY_COLD_PROJECT_DELETES").as_deref() != Ok("yes")
    {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path(project_id)) = path else {
        return not_found(request.headers());
    };
    let headers = request.headers();
    if !is_uuid(&project_id) {
        return not_found(headers);
    }
    match preflight(&storage.pool, &project_id, storage.integrations).await {
        Ok(Preflight::NotFound) => not_found(headers),
        // Connections outside the local integration store remain owned by the
        // original route's handle loop (projects.js:410-422).
        Ok(Preflight::Delegate) => original::proxy(State(original), request).await,
        // Session retirement failure maps to 409 in the shipped handler
        // (projects.js:414-417); the cold native process cannot retire sessions.
        Ok(Preflight::SessionRetirementUnavailable) => native_json(
            StatusCode::CONFLICT,
            json!({"error":"session_retirement_unavailable"}),
            headers,
        ),
        Ok(Preflight::Ready(connections)) => {
            if let Err(error) = delete_connections(&storage.pool, &connections).await {
                return internal(&error, headers);
            }
            if let Err(error) = delete_project(&storage.pool, &project_id).await {
                return internal(&error, headers);
            }
            let mut response = StatusCode::NO_CONTENT.into_response();
            add_cors(headers, response.headers_mut());
            response
        }
        Err(error) => internal(&error, headers),
    }
}

async fn preflight(
    pool: &PgPool,
    project_id: &str,
    integrations: &[&str],
) -> Result<Preflight, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    if !sqlx::query_scalar::<_, bool>(PROJECT_FOUND)
        .bind(LOCAL)
        .bind(project_id)
        .fetch_one(&mut *conn)
        .await?
    {
        return Ok(Preflight::NotFound);
    }
    if integrations.is_empty() {
        return Ok(Preflight::Ready(Vec::new()));
    }
    let connections = sqlx::query_as::<_, Connection>(CONNECTIONS)
        .bind(LOCAL)
        .bind(project_id)
        .bind(integrations)
        .fetch_all(&mut *conn)
        .await?;
    if connections.iter().any(|connection| !connection.owned) {
        return Ok(Preflight::Delegate);
    }
    if connections.iter().any(|connection| connection.has_session) {
        return Ok(Preflight::SessionRetirementUnavailable);
    }
    Ok(Preflight::Ready(connections))
}

// The original commits connection cleanup before attempting project and intake
// deletion. In particular, a late project failure does not restore the links.
async fn delete_connections(pool: &PgPool, connections: &[Connection]) -> Result<(), sqlx::Error> {
    if connections.is_empty() {
        return Ok(());
    }
    let mut conn = pool.acquire().await?;
    for connection in connections {
        sqlx::query(
            "DELETE FROM source_control_session_repositories sr USING factory_project_repositories pr \
             WHERE pr.connection_id = $1 AND sr.project_repository_id = pr.id::text",
        )
        .bind(&connection.id)
        .execute(&mut *conn)
        .await?;
        sqlx::query("DELETE FROM factory_project_repositories WHERE connection_id = $1")
            .bind(&connection.id)
            .execute(&mut *conn)
            .await?;
        sqlx::query("DELETE FROM factory_project_source_control_connections WHERE id = $1::uuid")
            .bind(&connection.id)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

async fn delete_project(pool: &PgPool, project_id: &str) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL SERIALIZABLE")
        .execute(&mut *tx)
        .await?;
    if !sqlx::query_scalar::<_, bool>(PROJECT_FOUND)
        .bind(LOCAL)
        .bind(project_id)
        .fetch_one(&mut *tx)
        .await?
    {
        return Ok(());
    }
    sqlx::query(
        "DELETE FROM intake_source_subscriptions WHERE org_id = $1 AND factory_project_id = $2",
    )
    .bind(LOCAL)
    .bind(project_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM factory_projects WHERE org_id = $1 AND id = $2::uuid")
        .bind(LOCAL)
        .bind(project_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

fn not_found(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error": "Project not found"}),
        headers,
    )
}

fn internal(error: &sqlx::Error, headers: &HeaderMap) -> Response {
    eprintln!("Native project deletion failed: {error}");
    let message = error
        .as_database_error()
        .map_or("Internal server error", |error| error.message());
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"internal_error", "message":message}),
        headers,
    )
}
