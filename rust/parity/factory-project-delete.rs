//! Persist the project deletion branch in the cold local lab.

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
    SELECT c.id::text
    FROM factory_project_source_control_connections c
    WHERE c.factory_project_id = $2 AND c.integration_id = ANY($3::text[])
      AND EXISTS (SELECT 1 FROM factory_projects p
                  WHERE p.id::text = c.factory_project_id AND p.org_id = $1)
    ORDER BY array_position($3::text[], c.integration_id), c.created_at, c.id";
// Sessions retired before a connection is removed. Retirement only acts on rows
// in the tenant org (session-retirement.js #retireSession); foreign-org rows are
// removed by the connection cleanup, which matches by project repository alone.
const RETIRABLE_SESSIONS: &str = "\
    SELECT s.id::text, s.session_id
    FROM source_control_sessions s
    JOIN factory_project_repositories pr ON pr.id::text = s.project_repository_id
    WHERE pr.connection_id = $1 AND s.org_id = $2
    ORDER BY s.created_at, s.id";

enum Preflight {
    NotFound,
    Ready(Vec<String>),
}

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    // Shared request middleware resolves Host/Origin and unsupported methods.
    if !matches!(original, Original::Disabled) {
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
    let connections = sqlx::query_scalar::<_, String>(CONNECTIONS)
        .bind(LOCAL)
        .bind(project_id)
        .bind(integrations)
        .fetch_all(&mut *conn)
        .await?;
    Ok(Preflight::Ready(connections))
}

// Mirrors projects.js:410-422: each connection's sessions are retired, then the
// connection is removed, before the project. Retirement commits per session and
// connection cleanup commits per statement, so a later failure keeps earlier
// effects, as the shipped handler does.
async fn delete_connections(pool: &PgPool, connections: &[String]) -> Result<(), sqlx::Error> {
    for connection in connections {
        let sessions = sqlx::query_as::<_, (String, String)>(RETIRABLE_SESSIONS)
            .bind(connection)
            .bind(LOCAL)
            .fetch_all(pool)
            .await?;
        for (id, session_id) in &sessions {
            retire_session(pool, id, session_id).await?;
        }
        remove_connection(pool, connection).await?;
    }
    Ok(())
}

// Mirrors SessionRetirementCoordinator with deleteSession. The lab's sandbox
// teardown is a no-op (no in-process memo, LocalSandbox.destroy without mounts),
// so the remaining effects are the board references and the session rows.
async fn retire_session(pool: &PgPool, id: &str, session_id: &str) -> Result<(), sqlx::Error> {
    let mut transaction = pool.begin().await?;
    sqlx::query(
        "UPDATE factory_board_items SET \
         sessions = (SELECT COALESCE(jsonb_object_agg(e.key, e.value), '{}'::jsonb) \
         FROM jsonb_each(sessions) AS e WHERE e.value->>'sessionId' <> $2), \
         revision = revision + 1, updated_at = now() \
         WHERE org_id = $1 AND EXISTS \
         (SELECT 1 FROM jsonb_each(sessions) AS e WHERE e.value->>'sessionId' = $2)",
    )
    .bind(LOCAL)
    .bind(session_id)
    .execute(&mut *transaction)
    .await?;
    sqlx::query("DELETE FROM source_control_session_repositories WHERE session_id = $1")
        .bind(session_id)
        .execute(&mut *transaction)
        .await?;
    sqlx::query("DELETE FROM source_control_sessions WHERE id = $1::uuid")
        .bind(id)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await
}

// Mirrors SourceControlStorage connections.delete: session links and sessions of
// the connection's repositories are removed regardless of org, then the
// repositories and the connection.
async fn remove_connection(pool: &PgPool, connection: &str) -> Result<(), sqlx::Error> {
    let mut conn = pool.acquire().await?;
    sqlx::query(
        "DELETE FROM source_control_session_repositories sr USING source_control_sessions s, factory_project_repositories pr \
         WHERE pr.connection_id = $1 AND s.project_repository_id = pr.id::text AND sr.session_id = s.session_id",
    )
    .bind(connection)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "DELETE FROM source_control_session_repositories sr USING factory_project_repositories pr \
         WHERE pr.connection_id = $1 AND sr.project_repository_id = pr.id::text",
    )
    .bind(connection)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "DELETE FROM source_control_sessions s USING factory_project_repositories pr \
         WHERE pr.connection_id = $1 AND s.project_repository_id = pr.id::text",
    )
    .bind(connection)
    .execute(&mut *conn)
    .await?;
    sqlx::query("DELETE FROM factory_project_repositories WHERE connection_id = $1")
        .bind(connection)
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM factory_project_source_control_connections WHERE id = $1::uuid")
        .bind(connection)
        .execute(&mut *conn)
        .await?;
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
