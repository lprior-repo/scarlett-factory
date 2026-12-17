use axum::Extension;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, Request};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use dev::session_runtime::start_session_sandbox;
use factory_live_sessions::session_manage_permission::{GatedSession, ManagePermission, OrgAdminCheck, Tenant, session_manage_permission};
use factory_live_sessions::session_sandbox_start::{HostError, StartSession};
#[cfg(target_os = "linux")]
use factory_live_sessions::session_sandbox_start::StartOutcome;
use mastra_sessions::memory_resource::memory_resource_of;
use mastra_sessions::{SessionIdentity, Thread, Visibility};
use sqlx::PgPool;

use super::super::{ProjectReads, native_json};
#[cfg(target_os = "linux")]
use super::super::factory_session_workspace;
use super::{LOCAL, Session, error_response, find_session, internal_error, method_not_found, not_found, run_bound};

const START_FORBIDDEN: &str =
    "Only the session's owner or an organization admin can start its sandbox.";

struct LocalAdmin;

impl OrgAdminCheck for LocalAdmin {
    fn is_organization_admin(&self, org_id: &str) -> Result<bool, HostError> {
        Ok(org_id == LOCAL)
    }
}

async fn own_thread(pool: &PgPool, session_id: &str) -> Result<Option<Thread>, sqlx::Error> {
    let row = sqlx::query_as::<_, (String, Option<String>, f64)>(
        "SELECT id, \"resourceId\", (extract(epoch from COALESCE(\"updatedAtZ\", \"updatedAt\")) * 1000)::float8 \
         FROM mastra_threads WHERE id = $1",
    )
    .bind(session_id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|(id, resource_id, updated_at_ms)| Thread {
        id,
        resource_id,
        updated_at_ms: updated_at_ms as i64,
    }))
}

async fn start_memory_resource(
    pool: &PgPool,
    session: &Session,
    session_id: &str,
) -> Result<String, sqlx::Error> {
    let own = own_thread(pool, session_id).await?;
    let run_bound = run_bound(pool, session, session_id).await?;
    let identity = SessionIdentity {
        session_id: session_id.to_owned(),
        user_id: session.user_id.clone(),
        factory_project_id: session.factory_project_id.clone(),
        branch: Some(session.branch.clone()),
        origin_session_id: session.origin_session_id.clone(),
        visibility: if session.visibility == "private" {
            Visibility::Private
        } else {
            Visibility::Org
        },
    };
    let resource = memory_resource_of(&identity, own.as_ref(), run_bound);
    super::super::factory_mastra_api_agent_controller::open_sandbox_thread(
        pool,
        session_id,
        &resource,
        &session.user_id,
    )
    .await?;
    Ok(resource)
}

pub(in crate::units) async fn sandbox_start(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::POST {
        return method_not_found();
    }
    let Ok(Path(session_id)) = path else {
        return not_found(request.headers());
    };
    let session = match find_session(&storage.pool, storage.integrations, &session_id).await {
        Ok(Some(session)) => session,
        Ok(None) => return not_found(request.headers()),
        Err(error) => {
            return internal_error(
                request.headers(),
                "Native sandbox start preflight failed",
                &error,
            );
        }
    };
    if let Err(response) = permit_start(&session, request.headers()) {
        return response;
    }
    launch(&storage, &session_id, &session, request.headers()).await
}

fn permit_start(session: &Session, headers: &axum::http::HeaderMap) -> Result<(), Response> {
    let gated = GatedSession {
        org_id: &session.org_id,
        user_id: &session.user_id,
        visibility: &session.visibility,
    };
    match session_manage_permission(
        Tenant {
            org_id: LOCAL,
            user_id: LOCAL,
        },
        gated,
        &LocalAdmin,
    ) {
        Ok(ManagePermission::Allowed) => Ok(()),
        Ok(ManagePermission::NotFound) => Err(not_found(headers)),
        Ok(ManagePermission::Forbidden) => Err(error_response(headers, START_FORBIDDEN, StatusCode::FORBIDDEN)),
        Err(error) => Err(error_response(headers, &error.0, StatusCode::INTERNAL_SERVER_ERROR)),
    }
}

async fn launch(storage: &ProjectReads, session_id: &str, session: &Session, headers: &axum::http::HeaderMap) -> Response {
    #[cfg(target_os = "linux")]
    let workspace = storage.session_workspace_map.as_ref().and_then(|map| {
        map.find(
            session_id,
            &session.id,
            &session.org_id,
            &session.user_id,
            session.factory_project_id.as_deref()?,
            session.value["projectRepositoryId"].as_str()?,
        )
    });
    #[cfg(target_os = "linux")]
    if workspace.is_some()
        && let Err(error) = storage.sessions.check_materializer_root(session_id).await
    {
        return factory_session_workspace::failed(headers, &error);
    }
    let sandbox_available = storage.version_control_configured;
    #[cfg(target_os = "linux")]
    let sandbox_available = sandbox_available || workspace.is_some();
    let memory = if storage.sessions.get_session(session_id).is_some() {
        None
    } else {
        Some(
            start_memory_resource(&storage.pool, session, session_id)
                .await
                .map_err(|error| HostError(error.to_string())),
        )
    };
    let start = StartSession {
        session_id: session_id.to_owned(),
        org_id: session.org_id.clone(),
        user_id: session.user_id.clone(),
        factory_project_id: session.factory_project_id.clone(),
        project_repository_id: session.value["projectRepositoryId"]
            .as_str()
            .map(str::to_owned),
        sandbox_available,
    };
    let outcome = start_session_sandbox(
        storage.sessions.clone(),
        storage.pool.clone(),
        memory,
        start,
    )
    .await;
    #[cfg(target_os = "linux")]
    if let Some(workspace) = workspace
        && outcome == StartOutcome::Started
        && let Err(error) = workspace.materialize(storage, session_id).await
    {
        return factory_session_workspace::failed(headers, &error);
    }
    let (status, body) = outcome.response();
    native_json(
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        body,
        headers,
    )
}
