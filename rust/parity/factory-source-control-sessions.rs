//! Native `GET /web/source-control/projects/{id}/sessions`.
//!
//! Original: `@mastra/factory/dist/routes/source-control-sessions.js:268-284` (`projectSessionRoutes`),
//! `storage/domains/source-control/base.js:292-294` (`isSeenBy`), `:369-391` (`toSession`),
//! `:1145-1148` (`sessions.list`), and `routes/project-sessions.js:8-68` (owner profiles).

use super::factory_request_gate::local_request;
use super::factory_source_control_reads::date_string;
use super::{ProjectReads, native_json};
use axum::{
    Extension,
    extract::{Path, Request},
    http::{HeaderMap, StatusCode},
    response::Response,
};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::{FromRow, PgExecutor, PgPool};

// The authenticated tenant. `LocalFactoryAuth` resolves the local request to org and user `local`
// (`@mastra/factory/dist/local-auth.js:3-7,39-46`).
pub(super) struct Tenant {
    pub(super) org: &'static str,
    pub(super) user: &'static str,
}

pub(super) const LOCAL_TENANT: Tenant = Tenant {
    org: "local",
    user: "local",
};

// Mirrors `resolveProjectRepository` (source-control-sessions.js:146-171): org-scoped through the connection and limited to the configured version-control integrations.
const REPOSITORY: &str = "SELECT pr.id::text AS id FROM factory_project_repositories pr \
JOIN factory_project_source_control_connections c ON c.id::text = pr.connection_id \
JOIN source_control_installations i ON i.id::text = c.installation_id \
JOIN source_control_repositories r ON r.id::text = pr.repository_id AND r.installation_id = c.installation_id \
WHERE pr.id = $2::uuid AND i.org_id = $1 AND i.integration_id = c.integration_id AND c.integration_id = ANY($3) \
AND EXISTS (SELECT 1 FROM factory_projects p WHERE p.id::text = c.factory_project_id AND p.org_id = $1)";
// Session columns shared by the list read and the POST create read-back (`factory-source-control-session-create.rs`).
// `sessions.list` filters by project repository only (base.js:1145-1148); order is storage insertion order.
pub(super) const SESSION_COLUMNS: &str = "s.id::text AS id, s.session_id, s.project_repository_id, s.factory_project_id, \
s.org_id, s.user_id, s.branch, s.title, s.visibility, s.origin_session_id, s.origin_thread_id, s.origin_muted_at, \
s.base_branch, s.sandbox_id, s.sandbox_workdir, s.materialized_at, s.first_message_at, \
s.first_meaningful_exec_at, s.created_at, s.updated_at";

/// The project repository `resolveProjectRepository` returns, as far as the session routes read it.
#[derive(FromRow)]
pub(super) struct Repository {
    pub(super) id: String,
}

#[derive(FromRow)]
pub(super) struct Session {
    id: String,
    pub(super) session_id: String,
    pub(super) project_repository_id: Option<String>,
    pub(super) factory_project_id: Option<String>,
    pub(super) org_id: String,
    pub(super) user_id: String,
    pub(super) branch: String,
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

pub(super) enum Lookup<T> {
    Found(T),
    Missing,
    // Postgres rejects text its `uuid` parser refuses (`is_pg_uuid`) before any row is read.
    Malformed,
}

fn is_private(session: &Session) -> bool {
    session.visibility.as_deref() == Some("private")
}

/// Accepts exactly the text PostgreSQL's `uuid_in` (`string_to_uuid`) accepts: optional braces, 32
/// hex digits, and an optional hyphen after every four digits. The `::uuid` cast in `REPOSITORY`
/// normalises the accepted text.
fn is_pg_uuid(text: &str) -> bool {
    let bytes = text.as_bytes();
    let braced = bytes.first() == Some(&b'{');
    let mut at = usize::from(braced);
    for group in 0..16 {
        let Some(&[high, low]) = bytes.get(at..at + 2) else {
            return false;
        };
        if !high.is_ascii_hexdigit() || !low.is_ascii_hexdigit() {
            return false;
        }
        at += 2;
        if group % 2 == 1 && group < 15 && bytes.get(at) == Some(&b'-') {
            at += 1;
        }
    }
    if braced {
        if bytes.get(at) != Some(&b'}') {
            return false;
        }
        at += 1;
    }
    at == bytes.len()
}

/// `resolveProjectRepository` for the tenant's org, read through `executor`.
pub(super) async fn project_repository(
    executor: impl PgExecutor<'_>,
    integrations: &[&str],
    tenant: &Tenant,
    id: &str,
) -> Result<Lookup<Repository>, sqlx::Error> {
    if !is_pg_uuid(id) {
        return Ok(Lookup::Malformed);
    }
    let found = sqlx::query_as::<_, Repository>(REPOSITORY)
        .bind(tenant.org)
        .bind(id)
        .bind(integrations)
        .fetch_optional(executor)
        .await?;
    Ok(found.map_or(Lookup::Missing, Lookup::Found))
}

/// The 500 for a session route whose lookup failed unexpectedly.
pub(super) fn internal_error(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"internal_error", "message":"Internal server error"}),
        headers,
    )
}

/// The 500 for a project-repository id Postgres refuses as a uuid, before any row is read.
pub(super) fn malformed_id(id: &str, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({
            "error": "internal_error",
            "message": format!("invalid input syntax for type uuid: \"{id}\""),
        }),
        headers,
    )
}

async fn sessions(
    pool: &PgPool,
    integrations: &[&str],
    tenant: &Tenant,
    id: &str,
) -> Result<Lookup<Value>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let repository = match project_repository(&mut *tx, integrations, tenant, id).await? {
        Lookup::Found(repository) => repository,
        Lookup::Missing => return Ok(Lookup::Missing),
        Lookup::Malformed => return Ok(Lookup::Malformed),
    };
    let rows = sqlx::query_as::<_, Session>(&format!(
        "SELECT {SESSION_COLUMNS} FROM source_control_sessions s WHERE s.project_repository_id = $1"
    ))
    .bind(&repository.id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    // `isSeenBy` (base.js:292-294) with the authenticated user as viewer.
    let listed = rows
        .iter()
        .filter(|session| !is_private(session) || session.user_id == tenant.user)
        .map(wire)
        .collect::<Vec<_>>();
    Ok(Lookup::Found(json!({ "sessions": listed })))
}

// `toSession` (base.js:369-391): the session as both the POST create answer and the list carry it.
pub(super) fn session_json(session: &Session) -> Value {
    json!({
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
    })
}

// `withOwnerProfile` (project-sessions.js:62-68) over `session_json`; only the list read applies it.
pub(super) fn wire(session: &Session) -> Value {
    let mut body = session_json(session);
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
    // `resolveOrgTenant` (source-control-sessions.js:128-146): without a tenant the answer is
    // auth_required before any project lookup.
    if !local_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized", "reason": "auth_required"}),
            request.headers(),
        );
    }
    match sessions(
        &storage.pool,
        storage.integrations,
        &LOCAL_TENANT,
        &project_repository_id,
    )
    .await
    {
        Ok(Lookup::Found(body)) => native_json(StatusCode::OK, body, request.headers()),
        Ok(Lookup::Missing) => native_json(
            StatusCode::NOT_FOUND,
            json!({ "error": "Project repository not found" }),
            request.headers(),
        ),
        Ok(Lookup::Malformed) => malformed_id(&project_repository_id, request.headers()),
        Err(error) => {
            eprintln!("Native source-control sessions read failed: {error}");
            internal_error(request.headers())
        }
    }
}
