//! Native `GET /web/source-control/projects/{id}/sessions`.
//!
//! Original: `@mastra/factory/dist/routes/source-control-sessions.js:268-284` (`projectSessionRoutes`),
//! `storage/domains/source-control/base.js:292-294` (`isSeenBy`), `:369-391` (`toSession`),
//! `:1145-1148` (`sessions.list`), and `routes/project-sessions.js:8-68` (owner profiles).

use super::factory_request_gate::local_request;
use super::factory_source_control_reads::date_string;
use super::factory_source_control_session_create::{
    CreateError, NewSession, by_session_id, create, parse_create_body,
};
use super::{ProjectReads, native_json};
use axum::{
    Extension,
    extract::{Path, Request},
    http::{HeaderMap, StatusCode},
    response::Response,
};
use chrono::{DateTime, Utc};
use dev::session_runtime::{SessionError, SessionRegistry, SessionSpec};
use serde_json::{Map, Value, json};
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
const REPOSITORY: &str = "SELECT pr.id::text AS id, COALESCE(pr.branch, r.default_branch) AS default_branch, \
c.factory_project_id FROM factory_project_repositories pr \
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
    pub(super) default_branch: String,
    pub(super) factory_project_id: String,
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

// Recorded original accepts a 4 MiB+ body on this route (replay-factory-source-control-session-create.sh,
// create-body-over-4mib-accepted); the original's own ceiling beyond that is not measured.
const BODY_LIMIT: usize = 16 * 1024 * 1024;

/// `POST /web/source-control/projects/{id}/sessions` (`source-control-sessions.js:286-357`).
pub(super) async fn create_source_control_session(
    Extension(storage): Extension<ProjectReads>,
    Path(project_repository_id): Path<String>,
    request: Request,
) -> Response {
    // `resolveOrgTenant` (source-control-sessions.js:128-146), as in the list read.
    if !local_request(&request) {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized", "reason": "auth_required"}),
            request.headers(),
        );
    }
    let repository = match project_repository(
        &storage.pool,
        storage.integrations,
        &LOCAL_TENANT,
        &project_repository_id,
    )
    .await
    {
        Ok(Lookup::Found(repository)) => repository,
        Ok(Lookup::Missing) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({ "error": "Project repository not found" }),
                request.headers(),
            );
        }
        Ok(Lookup::Malformed) => return malformed_id(&project_repository_id, request.headers()),
        Err(error) => {
            eprintln!("Native source-control session create failed: {error}");
            return internal_error(request.headers());
        }
    };
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let Ok(bytes) = axum::body::to_bytes(body, BODY_LIMIT).await else {
        return native_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error": "Request body too large"}),
            headers,
        );
    };
    let Ok(Value::Object(body)) = serde_json::from_slice::<Value>(&bytes) else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "Invalid JSON body"}),
            headers,
        );
    };
    let draft = match parse_create_body(&body, &repository.default_branch, || {
        uuid::Uuid::new_v4().to_string()
    }) {
        Ok(draft) => draft,
        Err(message) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({ "error": message }),
                headers,
            );
        }
    };
    let (session_id, branch) = (draft.session_id.as_str(), draft.branch.as_str());
    let requested = draft.requested_session_id.is_some();
    if requested {
        match by_session_id(&storage.pool, session_id).await {
            Ok(Some(existing)) if differs(&existing, &repository.id, branch) => {
                return conflict(headers);
            }
            Ok(Some(existing)) => return answer(&storage.sessions, &existing, headers).await,
            Ok(None) => {}
            Err(error) => return database_failure(&error, headers),
        }
    }
    let new = NewSession {
        session_id,
        project_repository_id: &repository.id,
        factory_project_id: &repository.factory_project_id,
        org_id: LOCAL_TENANT.org,
        user_id: LOCAL_TENANT.user,
        branch,
        base_branch: &draft.base_branch,
        title: draft.title.as_deref(),
        visibility: draft.visibility,
    };
    let session = match create(&storage.pool, &new, Utc::now()).await {
        Ok(session) => session,
        // The `.catch` (source-control-sessions.js:343-350): a requested id answers with its own row.
        Err(CreateError::UniqueViolation(error)) if requested => {
            match by_session_id(&storage.pool, session_id).await {
                Ok(Some(conflict_row)) => conflict_row,
                Ok(None) => return database_failure(&error, headers),
                Err(lookup) => return database_failure(&lookup, headers),
            }
        }
        Err(error) => {
            eprintln!("Native source-control session create failed: {error}");
            return internal_error(headers);
        }
    };
    if requested && (differs(&session, &repository.id, branch) || session.session_id != session_id)
    {
        return conflict(headers);
    }
    answer(&storage.sessions, &session, headers).await
}

/// The original's `differs` checks: the row belongs to another repository, org, user or branch.
fn differs(session: &Session, repository_id: &str, branch: &str) -> bool {
    session.project_repository_id.as_deref() != Some(repository_id)
        || session.org_id != LOCAL_TENANT.org
        || session.user_id != LOCAL_TENANT.user
        || session.branch != branch
}

fn conflict(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::CONFLICT,
        json!({"error": "Session ID conflict"}),
        headers,
    )
}

fn database_failure(error: &sqlx::Error, headers: &HeaderMap) -> Response {
    eprintln!("Native source-control session create failed: {error}");
    internal_error(headers)
}

/// `startUserSessionConversation` (source-control-sessions.js:198-218), then the 200 body with
/// `withCapabilities` (`recreateSandbox` false: the sandbox recreate gate is not ported here).
async fn answer(registry: &SessionRegistry, session: &Session, headers: &HeaderMap) -> Response {
    if let Err(error) = start_conversation(registry, session).await {
        eprintln!("Native source-control session start failed: {error}");
        return internal_error(headers);
    }
    let mut body = session_json(session);
    body["capabilities"] = json!({
        "recreateSandbox": false,
        "takeOwnership": false,
        "switchModel": true,
    });
    native_json(StatusCode::OK, json!({ "session": body }), headers)
}

/// Seeds the live session under the org-visible factory resource (or the user's private one), then
/// merges the factory and repository ids into its state (source-control-sessions.js:198-218).
async fn start_conversation(
    registry: &SessionRegistry,
    session: &Session,
) -> Result<(), SessionError> {
    let factory = session.factory_project_id.as_deref();
    let resource_id = match factory {
        Some(factory) if !is_private(session) => factory,
        _ => session.user_id.as_str(),
    };
    let live = registry
        .create_session(SessionSpec {
            id: session.session_id.clone(),
            owner_id: session.user_id.clone(),
            resource_id: resource_id.to_owned(),
            resource_explicit: false,
            org_id: Some(session.org_id.clone()),
            thread_id: None,
            project_id: None,
            initial_state: Map::new(),
        })
        .await?;
    if let Some(factory) = factory {
        let mut updates = Map::new();
        updates.insert("factoryProjectId".to_owned(), json!(factory));
        if let Some(repository) = &session.project_repository_id {
            updates.insert("projectRepositoryId".to_owned(), json!(repository));
        }
        live.state().merge(updates);
    }
    Ok(())
}
