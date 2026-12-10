//! Native `GET /web/source-control/projects/{id}/sessions`.
//!
//! Original: `@mastra/factory/dist/routes/source-control-sessions.js:268-284` (`projectSessionRoutes`),
//! `storage/domains/source-control/base.js:292-294` (`isSeenBy`), `:369-391` (`toSession`),
//! `:1145-1148` (`sessions.list`), and `routes/project-sessions.js:8-68` (owner profiles).

use super::factory_projects::is_uuid;
use super::factory_source_control_reads::date_string;
use super::{ProjectReads, native_json};
use axum::{
    Extension,
    extract::{Path, Request},
    http::StatusCode,
    response::Response,
};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{FromRow, PgPool};

// Mirrors `resolveProjectRepository` (source-control-sessions.js:146-170): org-scoped through the connection.
const REPOSITORY: &str = "SELECT pr.id::text FROM factory_project_repositories pr \
JOIN factory_project_source_control_connections c ON c.id::text = pr.connection_id \
JOIN source_control_installations i ON i.id::text = c.installation_id \
WHERE pr.id = $2::uuid AND i.org_id = $1 AND i.integration_id = c.integration_id \
AND EXISTS (SELECT 1 FROM factory_projects p WHERE p.id::text = c.factory_project_id AND p.org_id = $1)";
// `sessions.list` filters by project repository only (base.js:1145-1148); order is storage insertion order.
const SESSIONS: &str = "SELECT s.id::text AS id, s.session_id, s.project_repository_id, s.factory_project_id, \
s.org_id, s.user_id, s.branch, s.title, s.visibility, s.origin_session_id, s.origin_thread_id, s.origin_muted_at, \
s.base_branch, s.sandbox_id, s.sandbox_workdir, s.materialized_at, s.first_message_at, \
s.first_meaningful_exec_at, s.created_at, s.updated_at \
FROM source_control_sessions s WHERE s.project_repository_id = $1";

#[derive(FromRow)]
struct Session {
    id: String,
    session_id: String,
    project_repository_id: Option<String>,
    factory_project_id: Option<String>,
    org_id: String,
    user_id: String,
    branch: String,
    title: Option<String>,
    // Nullable in the schema; `toSession` maps anything but "private" to "org".
    visibility: Option<String>,
    origin_session_id: Option<String>,
    origin_thread_id: Option<String>,
    origin_muted_at: Option<DateTime<Utc>>,
    base_branch: String,
    sandbox_id: Option<String>,
    sandbox_workdir: Option<String>,
    materialized_at: Option<DateTime<Utc>>,
    first_message_at: Option<DateTime<Utc>>,
    first_meaningful_exec_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

enum Lookup {
    Found(Value),
    Missing,
    // Postgres rejects a non-uuid bind for the `uuid` primary key before any row is read.
    Malformed,
}

fn is_private(session: &Session) -> bool {
    session.visibility.as_deref() == Some("private")
}

async fn sessions(pool: &PgPool, id: &str) -> Result<Lookup, sqlx::Error> {
    if !is_uuid(id) {
        return Ok(Lookup::Malformed);
    }
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let repository: Option<(String,)> = sqlx::query_as(REPOSITORY)
        .bind("local")
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
    let Some((repository_id,)) = repository else {
        return Ok(Lookup::Missing);
    };
    let rows = sqlx::query_as::<_, Session>(SESSIONS)
        .bind(&repository_id)
        .fetch_all(&mut *tx)
        .await?;
    tx.commit().await?;
    // `isSeenBy` (base.js:292-294) with viewer `local`.
    let listed = rows
        .iter()
        .filter(|session| !is_private(session) || session.user_id == "local")
        .map(wire)
        .collect::<Vec<_>>();
    Ok(Lookup::Found(json!({ "sessions": listed })))
}

// `toSession` (base.js:369-391) followed by `withOwnerProfile` (project-sessions.js:62-68).
fn wire(session: &Session) -> Value {
    let mut body = json!({
        "id": session.id,
        "sessionId": session.session_id,
        "projectRepositoryId": session.project_repository_id,
        "factoryProjectId": session.factory_project_id,
        "orgId": session.org_id,
        "userId": session.user_id,
        "branch": session.branch,
        "title": session.title,
        "visibility": if is_private(session) { "private" } else { "org" },
        "originSessionId": session.origin_session_id,
        "originThreadId": session.origin_thread_id,
        "originMutedAt": session.origin_muted_at.as_ref().map(date_string),
        "baseBranch": session.base_branch,
        "sandboxId": session.sandbox_id,
        "sandboxWorkdir": session.sandbox_workdir,
        "materializedAt": session.materialized_at.as_ref().map(date_string),
        "firstMessageAt": session.first_message_at.as_ref().map(date_string),
        "firstMeaningfulExecAt": session.first_meaningful_exec_at.as_ref().map(date_string),
        "createdAt": date_string(&session.created_at),
        "updatedAt": date_string(&session.updated_at),
    });
    // `isFactoryPrincipalId` (storage/domains/projects/base.js:37-38) owners resolve to "Factory".
    if session.user_id.starts_with("factory-project:") {
        body["owner"] = json!({ "id": session.user_id, "name": "Factory" });
    }
    body
}

pub(super) async fn source_control_sessions(
    Extension(storage): Extension<ProjectReads>,
    Path(project_repository_id): Path<String>,
    request: Request,
) -> Response {
    match sessions(&storage.pool, &project_repository_id).await {
        Ok(Lookup::Found(body)) => native_json(StatusCode::OK, body, request.headers()),
        Ok(Lookup::Missing) => native_json(
            StatusCode::NOT_FOUND,
            json!({ "error": "Project repository not found" }),
            request.headers(),
        ),
        Ok(Lookup::Malformed) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({
                "error": "internal_error",
                "message": format!("invalid input syntax for type uuid: \"{project_repository_id}\""),
            }),
            request.headers(),
        ),
        Err(error) => {
            eprintln!("Native source-control sessions read failed: {error}");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"internal_error", "message":"Internal server error"}),
                request.headers(),
            )
        }
    }
}
