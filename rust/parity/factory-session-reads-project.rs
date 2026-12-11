//! Native storage projection for the read-only Factory project sessions collection.

use super::{Original, ProjectReads, native_json, native_raw_json};
use axum::{
    Extension,
    extract::{Path, Request, State},
    http::StatusCode,
    response::Response,
};
use chrono::{DateTime, Utc};
use serde_json::json;
use sqlx::PgPool;

const PROJECT: &str =
    "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE id = $2::uuid AND org_id = $1)";
// source-control-sessions.js:279-284 returns the full sessions.list result.
const SESSIONS: &str = "SELECT s.id::text AS id, s.session_id, s.project_repository_id, s.factory_project_id, s.org_id, s.user_id, s.branch, s.title, s.visibility, s.origin_session_id, s.origin_thread_id, s.origin_muted_at, s.base_branch, s.sandbox_id, s.sandbox_workdir, s.materialized_at, s.first_message_at, s.first_meaningful_exec_at, s.created_at, s.updated_at FROM source_control_sessions s JOIN factory_project_repositories r ON r.id::text = s.project_repository_id JOIN factory_project_source_control_connections c ON c.id::text = r.connection_id WHERE s.org_id = $1 AND s.factory_project_id = $2 AND c.factory_project_id = $2 AND c.integration_id = ANY($3) ORDER BY s.created_at ASC, s.id ASC";
const DETAIL: &str = "SELECT s.id::text AS id, s.session_id, s.project_repository_id, s.factory_project_id, s.org_id, s.user_id, s.branch, s.title, s.visibility, s.origin_session_id, s.origin_thread_id, s.origin_muted_at, s.base_branch, s.sandbox_id, s.sandbox_workdir, s.materialized_at, s.first_message_at, s.first_meaningful_exec_at, s.created_at, s.updated_at FROM source_control_sessions s JOIN factory_project_repositories r ON r.id::text = s.project_repository_id JOIN factory_project_source_control_connections c ON c.id::text = r.connection_id WHERE s.session_id = $1 AND c.integration_id = ANY($2)";
const THREAD_RESOURCE: &str = "SELECT \"resourceId\" FROM mastra_threads WHERE id = $1";
const FOLLOWS: &str = "SELECT session_id, work_item_id::text AS work_item_id FROM factory_work_item_subscriptions WHERE org_id = $1 AND factory_project_id = $2 ORDER BY created_at, id";

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error(transparent)]
    Sql(#[from] sqlx::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

#[derive(sqlx::FromRow)]
struct Session {
    id: String,
    session_id: String,
    project_repository_id: Option<String>,
    factory_project_id: Option<String>,
    org_id: String,
    user_id: String,
    branch: String,
    title: Option<String>,
    visibility: String,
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

#[derive(sqlx::FromRow)]
struct Follow {
    session_id: String,
    work_item_id: String,
}

enum Read {
    Found(String),
    ProjectNotFound,
}

async fn project_sessions(
    pool: &PgPool,
    project_id: &str,
    integrations: &[&str],
) -> Result<Read, Error> {
    if !super::factory_projects::is_uuid(project_id)
        || project_id.bytes().any(|byte| byte.is_ascii_uppercase())
    {
        return Ok(Read::ProjectNotFound);
    }
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let exists: bool = sqlx::query_scalar(PROJECT)
        .bind("local")
        .bind(project_id)
        .fetch_one(&mut *tx)
        .await?;
    if !exists {
        return Ok(Read::ProjectNotFound);
    }
    let sessions = sqlx::query_as::<_, Session>(SESSIONS)
        .bind("local")
        .bind(project_id)
        .bind(integrations)
        .fetch_all(&mut *tx)
        .await?;
    let follows = sqlx::query_as::<_, Follow>(FOLLOWS)
        .bind("local")
        .bind(project_id)
        .fetch_all(&mut *tx)
        .await?;
    tx.commit().await?;
    let listed = sessions
        .iter()
        .filter(|session| session.visibility != "private" || session.user_id == "local")
        .map(|session| {
            let followed = follows
                .iter()
                .filter(|follow| follow.session_id == session.session_id)
                .map(|follow| follow.work_item_id.clone())
                .collect::<Vec<_>>();
            let item = serde_json::json!({
                "id": session.id,
                "sessionId": session.session_id,
                "projectRepositoryId": session.project_repository_id,
                "factoryProjectId": session.factory_project_id,
                "orgId": session.org_id,
                "userId": session.user_id,
                "branch": session.branch,
                "title": session.title,
                "visibility": session.visibility,
                "originSessionId": session.origin_session_id,
                "originThreadId": session.origin_thread_id,
                "originMutedAt": session.origin_muted_at.map(datetime),
                "baseBranch": session.base_branch,
                "sandboxId": session.sandbox_id,
                "sandboxWorkdir": session.sandbox_workdir,
                "materializedAt": session.materialized_at.map(datetime),
                "firstMessageAt": session.first_message_at.map(datetime),
                "firstMeaningfulExecAt": session.first_meaningful_exec_at.map(datetime),
                "createdAt": datetime(session.created_at),
                "updatedAt": datetime(session.updated_at),
                "followedWorkItemIds": followed
            });
            item
        })
        .collect::<Vec<_>>();
    Ok(Read::Found(serde_json::to_string(
        &serde_json::json!({"sessions": listed}),
    )?))
}

fn datetime(value: DateTime<Utc>) -> String {
    value.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

enum Detail {
    Found(String),
    NotFound,
}

/// The local viewer administers org `local` (LocalFactoryAuth), so a Factory session's model can be switched.
const LOCAL_VIEWER_IS_ADMIN: bool = true;
const RUN_BOUND: &str = "SELECT EXISTS (SELECT 1 FROM factory_run_bindings WHERE org_id = $1 AND factory_project_id = $2 AND session_id = $3)";

/// ownershipLock (source-control-sessions.js:88-92): why the owner of a session may not change it.
async fn ownership_lock(pool: &PgPool, session: &Session) -> Result<Option<&'static str>, Error> {
    if session.branch.starts_with("slack/") {
        return Ok(Some("slack-thread"));
    }
    if session
        .origin_session_id
        .as_deref()
        .is_some_and(|id| !id.is_empty())
    {
        return Ok(Some("side-session"));
    }
    let Some(project) = session.factory_project_id.as_deref() else {
        return Ok(None);
    };
    let bound: bool = sqlx::query_scalar(RUN_BOUND)
        .bind(&session.org_id)
        .bind(project)
        .bind(&session.session_id)
        .fetch_one(pool)
        .await?;
    Ok(bound.then_some("card"))
}

async fn session_detail(
    pool: &PgPool,
    session_id: &str,
    integrations: &[&str],
) -> Result<Detail, Error> {
    let Some(session) = sqlx::query_as::<_, Session>(DETAIL)
        .bind(session_id)
        .bind(integrations)
        .fetch_optional(pool)
        .await?
    else {
        return Ok(Detail::NotFound);
    };
    if session.org_id != "local" || session.visibility == "private" && session.user_id != "local" {
        return Ok(Detail::NotFound);
    }
    // source-control-sessions.js:449-450 hides unreadable and missing sessions as 404.
    let resource: Option<String> = sqlx::query_scalar(THREAD_RESOURCE)
        .bind(session_id)
        .fetch_optional(pool)
        .await?;
    let project = session.factory_project_id.as_deref();
    let acceptable = resource.as_deref().is_some_and(|value| {
        value == session_id
            || value == "local"
            || session.visibility == "org" && Some(value) == project
    });
    let resource_id = match (acceptable, resource) {
        (true, Some(value)) => value,
        (_, _) if session.visibility == "org" => {
            project.map_or_else(|| "local".to_owned(), str::to_owned)
        }
        _ => "local".to_owned(),
    };
    // ownershipRefusal (source-control-sessions.js:454): the owner has no refusal, and a session
    // outside a Factory project, or under a lock, refuses takeover.
    let is_owner = session.user_id == "local";
    let lock = match project {
        Some(_) if !is_owner => ownership_lock(pool, &session).await?,
        _ => None,
    };
    let take_ownership = !is_owner && project.is_some() && lock.is_none();
    // canSwitchSessionModel (session-access.js:23): the owner, or an org admin for a Factory session.
    let switch_model = is_owner
        || factory_live_sessions::session_access::is_factory_principal_id(&session.user_id)
            && LOCAL_VIEWER_IS_ADMIN;
    // canRecreateSandbox is false: the lab configures no session retirement.
    let mut capabilities = json!({
        "recreateSandbox": false,
        "takeOwnership": take_ownership,
        "switchModel": switch_model,
    });
    if let Some(lock) = lock {
        capabilities["ownershipLock"] = json!(lock);
    }
    let mut view = json!({
        "id": session.id,
        "sessionId": session.session_id,
        "projectRepositoryId": session.project_repository_id,
        "factoryProjectId": session.factory_project_id,
        "orgId": session.org_id,
        "userId": session.user_id,
        "branch": session.branch,
        "title": session.title,
        "visibility": session.visibility,
        "originSessionId": session.origin_session_id,
        "originThreadId": session.origin_thread_id,
        "originMutedAt": session.origin_muted_at.map(datetime),
        "baseBranch": session.base_branch,
        "sandboxId": session.sandbox_id,
        "sandboxWorkdir": session.sandbox_workdir,
        "materializedAt": session.materialized_at.map(datetime),
        "firstMessageAt": session.first_message_at.map(datetime),
        "firstMeaningfulExecAt": session.first_meaningful_exec_at.map(datetime),
        "createdAt": datetime(session.created_at),
        "updatedAt": datetime(session.updated_at)
    });
    if factory_live_sessions::session_access::is_factory_principal_id(&session.user_id) {
        // withOwnerProfile (project-sessions.js:62): a Factory principal is named "Factory".
        view["owner"] = json!({"id": session.user_id, "name": "Factory"});
    }
    view["capabilities"] = capabilities;
    view["resourceId"] = json!(resource_id);
    Ok(Detail::Found(serde_json::to_string(
        &json!({ "session": view }),
    )?))
}
pub(super) async fn user_session_handle(
    State(_original_state): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, axum::extract::rejection::PathRejection>,
    request: Request,
) -> Response {
    let (Some(integrations), Ok(Path(session_id))) = (storage.cold_session_integrations, path)
    else {
        return native_raw_json(
            StatusCode::NOT_FOUND,
            r#"{"error":"Session not found"}"#,
            request.headers(),
        );
    };
    match session_detail(&storage.pool, &session_id, integrations).await {
        Ok(Detail::Found(body)) => native_raw_json(StatusCode::OK, body, request.headers()),
        Ok(Detail::NotFound) => native_raw_json(
            StatusCode::NOT_FOUND,
            r#"{"error":"Session not found"}"#,
            request.headers(),
        ),
        Err(error) => {
            eprintln!("Native user session lookup failed: {error}");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal Server Error"}),
                request.headers(),
            )
        }
    }
}
pub(super) async fn handle(
    State(_original_state): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, axum::extract::rejection::PathRejection>,
    request: Request,
) -> Response {
    let (Some(integrations), Ok(Path(id))) = (storage.cold_session_integrations, path) else {
        // source-control-sessions.js:277-278 returns 404 when the project cannot resolve.
        return native_raw_json(
            StatusCode::NOT_FOUND,
            r#"{"error":"Factory not found"}"#,
            request.headers(),
        );
    };
    match project_sessions(&storage.pool, &id, integrations).await {
        Ok(Read::Found(body)) => native_raw_json(StatusCode::OK, body, request.headers()),
        Ok(Read::ProjectNotFound) => native_raw_json(
            StatusCode::NOT_FOUND,
            r#"{"error":"Factory not found"}"#,
            request.headers(),
        ),
        Err(error) => {
            eprintln!("Native project sessions fallback: {error}");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal Server Error"}),
                request.headers(),
            )
        }
    }
}
