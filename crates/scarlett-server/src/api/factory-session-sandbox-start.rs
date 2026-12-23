use axum::Extension;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, Request};
use axum::http::StatusCode;
use axum::response::Response;
use scarlett_runtime::live_sessions::session_manage_permission::{
    GatedSession, ManagePermission, OrgAdminCheck, Tenant, session_manage_permission,
};
#[cfg(target_os = "linux")]
use scarlett_runtime::live_sessions::session_sandbox_start::StartOutcome;
use scarlett_runtime::live_sessions::session_sandbox_start::{HostError, StartSession};
use scarlett_runtime::session_runtime::start_session_sandbox;
use scarlett_runtime::sessions::memory_resource::memory_resource_of;
use scarlett_runtime::sessions::{SessionIdentity, Thread, Visibility};
use sqlx::PgPool;

#[cfg(target_os = "linux")]
use super::super::factory_session_workspace;
use super::super::{ProjectReads, native_json};
use super::{LOCAL, Session, error_response, not_found, run_bound};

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
         FROM scarlett_threads WHERE id = $1",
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
    super::super::factory_scarlett_api_agent_controller::open_sandbox_thread(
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
    let (session_id, session) = match super::sandbox_post_preflight(
        &storage,
        request.method() == axum::http::Method::POST,
        path,
        request.headers(),
        "Native sandbox start preflight failed",
    )
    .await
    {
        Ok(session) => session,
        Err(response) => return response,
    };
    if let Err(response) = permit_start(&session, request.headers()) {
        return response;
    }
    launch(&storage, &session_id, &session, request.headers()).await
}

pub(super) fn permit_start(
    session: &Session,
    headers: &axum::http::HeaderMap,
) -> Result<(), Response> {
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
        Ok(ManagePermission::Forbidden) => Err(error_response(
            headers,
            START_FORBIDDEN,
            StatusCode::FORBIDDEN,
        )),
        Err(error) => Err(error_response(
            headers,
            &error.0,
            StatusCode::INTERNAL_SERVER_ERROR,
        )),
    }
}

#[cfg(target_os = "linux")]
pub(super) async fn restore_workspace(
    storage: &ProjectReads,
    session_id: &str,
    resource: &str,
    session: &Session,
    mapping: &factory_session_workspace::Mapping,
) -> Result<(), scarlett_runtime::turn::FactoryError> {
    use scarlett_runtime::turn::FactoryError;
    storage
        .sessions
        .check_materializer_root(session_id)
        .await
        .map_err(|error| FactoryError::new(error.to_string()))?;
    let identity = StartSession {
        session_id: session_id.to_owned(),
        org_id: session.org_id.clone(),
        user_id: session.user_id.clone(),
        factory_project_id: session.factory_project_id.clone(),
        project_repository_id: session.value["projectRepositoryId"]
            .as_str()
            .map(str::to_owned),
        sandbox_available: true,
    };
    let start = start_session_sandbox(
        storage.sessions.clone(),
        storage.pool.clone(),
        Some(Ok(resource.to_owned())),
        identity,
    )
    .await;
    if start != StartOutcome::Started {
        return Err(FactoryError::new(
            "could not reopen the authorized session sandbox",
        ));
    }
    mapping
        .materialize(storage, session_id)
        .await
        .map_err(|error| FactoryError::new(error.to_string()))
}

pub(super) async fn launch(
    storage: &ProjectReads,
    session_id: &str,
    session: &Session,
    headers: &axum::http::HeaderMap,
) -> Response {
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
