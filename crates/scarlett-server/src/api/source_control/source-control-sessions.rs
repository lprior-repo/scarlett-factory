use super::contract::ApiPrincipal;
use super::request_auth::{RequestAuth, resolve_request_auth};
use super::source_control_reads::date_string;
use super::source_control_session_create::{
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
use scarlett_runtime::session_runtime::{SessionError, SessionRegistry, SessionSpec};
use serde_json::{Map, Value, json};
use sqlx::{FromRow, PgExecutor, PgPool};

const REPOSITORY: &str = "SELECT pr.id::text AS id, COALESCE(pr.branch, r.default_branch) AS default_branch, \
c.factory_project_id FROM factory_project_repositories pr \
JOIN factory_project_source_control_connections c ON c.id::text = pr.connection_id \
JOIN source_control_installations i ON i.id::text = c.installation_id \
JOIN source_control_repositories r ON r.id::text = pr.repository_id AND r.installation_id = c.installation_id \
WHERE pr.id = $2::uuid AND i.org_id = $1 AND i.integration_id = c.integration_id AND c.integration_id = ANY($3) \
AND EXISTS (SELECT 1 FROM projects p WHERE p.id::text = c.factory_project_id AND p.org_id = $1)";
pub(super) const SESSION_COLUMNS: &str = "s.id::text AS id, s.session_id, s.project_repository_id, s.factory_project_id, \
s.org_id, s.user_id, s.branch, s.title, s.visibility, s.origin_session_id, s.origin_thread_id, s.origin_muted_at, \
s.base_branch, s.sandbox_id, s.sandbox_workdir, s.materialized_at, s.first_message_at, \
s.first_meaningful_exec_at, s.created_at, s.updated_at";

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
    Malformed,
}

fn is_private(session: &Session) -> bool {
    session.visibility.as_deref() == Some("private")
}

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

pub(super) async fn project_repository(
    executor: impl PgExecutor<'_>,
    integrations: &[&str],
    auth: &RequestAuth,
    principal: Option<&ApiPrincipal>,
    id: &str,
) -> Result<Lookup<Repository>, sqlx::Error> {
    if !is_pg_uuid(id) {
        return Ok(Lookup::Malformed);
    }
    let found = sqlx::query_as::<_, Repository>(REPOSITORY)
        .bind(&auth.org_id)
        .bind(id)
        .bind(integrations)
        .fetch_optional(executor)
        .await?;
    Ok(found.filter(|repo| {
        uuid::Uuid::parse_str(&repo.factory_project_id).is_ok_and(|project| {
            auth.project_id.is_none_or(|selected| selected == project)
                && principal.is_none_or(|principal| principal.allows_project(project))
        })
    }).map_or(Lookup::Missing, Lookup::Found))
}

pub(super) fn internal_error(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"internal_error", "message":"Internal server error"}),
        headers,
    )
}

pub(super) fn malformed_id(id: &str, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::BAD_REQUEST,
        json!({
            "error": "invalid_request",
            "message": format!("invalid input syntax for type uuid: \"{id}\""),
        }),
        headers,
    )
}

async fn sessions(
    pool: &PgPool,
    integrations: &[&str],
    auth: &RequestAuth,
    principal: Option<&ApiPrincipal>,
    id: &str,
) -> Result<Lookup<Value>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let repository = match project_repository(&mut *tx, integrations, auth, principal, id).await? {
        Lookup::Found(repository) => repository,
        Lookup::Missing => return Ok(Lookup::Missing),
        Lookup::Malformed => return Ok(Lookup::Malformed),
    };
    let rows = sqlx::query_as::<_, Session>(&format!(
        "SELECT {SESSION_COLUMNS} FROM source_control_sessions s WHERE s.project_repository_id = $1 AND s.org_id = $2 AND s.factory_project_id::text = $3"
    ))
    .bind(&repository.id)
    .bind(&auth.org_id)
    .bind(&repository.factory_project_id)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let listed = rows
        .iter()
        .filter(|session| !is_private(session) || session.user_id == auth.user_id)
        .map(wire)
        .collect::<Vec<_>>();
    Ok(Lookup::Found(json!({ "sessions": listed })))
}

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

pub(super) fn wire(session: &Session) -> Value {
    let mut body = session_json(session);
    if session.user_id.starts_with("factory-project:") {
        body["owner"] = json!({ "id": session.user_id, "name": "Factory" });
    }
    body
}

fn session_integrations(storage: &ProjectReads, request: &Request) -> &'static [&'static str] {
    if !request.uri().path().starts_with("/web/github/") {
        return storage.integrations;
    }
    if storage.integrations.contains(&"github") {
        &["github"]
    } else {
        &[]
    }
}

pub(super) async fn source_control_sessions(
    Extension(storage): Extension<ProjectReads>,
    Path(project_repository_id): Path<String>,
    request: Request,
) -> Response {
    let Ok(auth) = resolve_request_auth(&request) else {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized", "reason": "auth_required"}),
            request.headers(),
        );
    };
    let principal = request.extensions().get::<ApiPrincipal>();
    match sessions(
        &storage.pool,
        session_integrations(&storage, &request),
        &auth,
        principal,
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
            tracing::error!("Native source-control sessions read failed: {error}");
            internal_error(request.headers())
        }
    }
}

const BODY_LIMIT: usize = 16 * 1024 * 1024;

pub(super) async fn create_source_control_session(
    Extension(storage): Extension<ProjectReads>,
    Path(project_repository_id): Path<String>,
    request: Request,
) -> Response {
    let Ok(auth) = resolve_request_auth(&request) else {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized", "reason": "auth_required"}),
            request.headers(),
        );
    };
    let principal = request.extensions().get::<ApiPrincipal>();
    let repository = match project_repository(
        &storage.pool,
        session_integrations(&storage, &request),
        &auth,
        principal,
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
            tracing::error!("Native source-control session create failed: {error}");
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
            Ok(Some(existing)) if differs(&existing, &repository.id, branch, &auth) => {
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
        org_id: &auth.org_id,
        user_id: &auth.user_id,
        branch,
        base_branch: &draft.base_branch,
        title: draft.title.as_deref(),
        visibility: draft.visibility,
    };
    let session = match create(&storage.pool, &new, Utc::now()).await {
        Ok(session) => session,
        Err(CreateError::UniqueViolation(error)) if requested => {
            match by_session_id(&storage.pool, session_id).await {
                Ok(Some(conflict_row)) => conflict_row,
                Ok(None) => return database_failure(&error, headers),
                Err(lookup) => return database_failure(&lookup, headers),
            }
        }
        Err(error @ (CreateError::BranchHeld { .. } | CreateError::OwnershipMismatch(_))) => {
            return native_json(
                StatusCode::CONFLICT,
                json!({ "error": error.to_string() }),
                headers,
            );
        }
        Err(error) => {
            tracing::error!("Native source-control session create failed: {error}");
            return internal_error(headers);
        }
    };
    if requested && (differs(&session, &repository.id, branch, &auth) || session.session_id != session_id)
    {
        return conflict(headers);
    }
    answer(&storage.sessions, &session, headers).await
}

fn differs(session: &Session, repository_id: &str, branch: &str, auth: &RequestAuth) -> bool {
    session.project_repository_id.as_deref() != Some(repository_id)
        || session.org_id != auth.org_id
        || session.user_id != auth.user_id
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
    tracing::error!("Native source-control session create failed: {error}");
    internal_error(headers)
}

async fn answer(registry: &SessionRegistry, session: &Session, headers: &HeaderMap) -> Response {
    if let Err(error) = start_conversation(registry, session).await {
        tracing::error!("Native source-control session start failed: {error}");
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

async fn start_conversation(
    registry: &SessionRegistry,
    session: &Session,
) -> Result<(), SessionError> {
    let factory = session.factory_project_id.as_deref();
    let resource_id = match factory {
        Some(factory) if !is_private(session) => factory,
        _ => session.user_id.as_str(),
    };
    let live = registry.create_session(SessionSpec {
        id: session.session_id.clone(),
        owner_id: session.user_id.clone(),
        resource_id: resource_id.to_owned(),
        resource_explicit: false,
        org_id: Some(session.org_id.clone()),
        thread_id: None,
        project_id: factory.map(str::to_owned),
        initial_state: Map::new(),
    })?;
    if let Some(factory) = factory {
        let mut updates = Map::new();
        updates.insert("factoryProjectId".to_owned(), json!(factory));
        updates.insert("factoryOrgId".to_owned(), json!(session.org_id));
        if let Some(repository) = &session.project_repository_id {
            updates.insert("projectRepositoryId".to_owned(), json!(repository));
        }
        live.state().merge(updates);
    }
    Ok(())
}
