use std::sync::Arc;

use axum::http::{HeaderMap, StatusCode};
use scarlett_runtime::session_runtime::{
    workspace_fs::Checkout,
    workspace_registration::{
        ReadError, WorkspaceReadIdentity, WorkspaceReadLease, WorkspaceRegistration,
    },
};
use serde_json::{Value, json};

use super::{ProjectReads, native_json};
use crate::units::{factory_request_auth::RequestAuth, parity::mastra::stored_scope::StoredScope};

pub(in crate::units) async fn read<T: Send + 'static>(
    storage: &ProjectReads,
    auth: &RequestAuth,
    id: &str,
    operation: impl FnOnce(&Checkout) -> T + Send + 'static,
) -> Result<Option<T>, ReadError> {
    let Some(entry) = storage.sessions.registered_workspace(id) else {
        return Ok(None);
    };
    read_entry(storage, auth, entry, operation).await
}

#[cfg(target_os = "linux")]
pub(in crate::units) async fn read_scoped<T: Send + 'static>(
    storage: &ProjectReads,
    auth: &RequestAuth,
    scope: &StoredScope,
    id: &str,
    operation: impl FnOnce(&Checkout) -> T + Send + 'static,
) -> Result<Option<T>, ReadError> {
    let Some(entry) = storage.sessions.registered_workspace(id) else {
        return Ok(None);
    };
    if entry.binding().project_id != scope.project_id() {
        return Ok(None);
    }
    read_entry(storage, auth, entry, operation).await
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "workspace publication does not use pinned reads yet"
    )
)]
pub(in crate::units) async fn publication_lease(
    storage: &ProjectReads,
    auth: &RequestAuth,
    id: &str,
    expected: &WorkspaceReadIdentity,
) -> Result<Option<WorkspaceReadLease>, ReadError> {
    let Some(entry) = storage.sessions.registered_workspace(id) else {
        return Ok(None);
    };
    if entry.binding().pinned_revision.as_deref() != Some(expected.pinned_revision()) {
        return Ok(None);
    }
    let Some(escrow) = entry.try_read(
        &storage.pool,
        storage.integrations,
        &auth.org_id,
        &auth.user_id,
    )?
    else {
        return Ok(None);
    };
    escrow.verify_identity(expected).await
}

pub(in crate::units) async fn read_entry<T: Send + 'static>(
    storage: &ProjectReads,
    auth: &RequestAuth,
    entry: Arc<WorkspaceRegistration>,
    operation: impl FnOnce(&Checkout) -> T + Send + 'static,
) -> Result<Option<T>, ReadError> {
    let Some(escrow) = entry.try_read(
        &storage.pool,
        storage.integrations,
        &auth.org_id,
        &auth.user_id,
    )?
    else {
        return Ok(None);
    };
    escrow.run(operation).await
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "workspace publication does not use pinned reads yet"
    )
)]
pub(in crate::units) async fn read_with_identity<T: Send + 'static>(
    storage: &ProjectReads,
    auth: &RequestAuth,
    id: &str,
    operation: impl FnOnce(&Checkout, &str) -> T + Send + 'static,
) -> Result<Option<(T, WorkspaceReadIdentity)>, ReadError> {
    let Some(entry) = storage.sessions.registered_workspace(id) else {
        return Ok(None);
    };
    let Some(escrow) = entry.try_read(
        &storage.pool,
        storage.integrations,
        &auth.org_id,
        &auth.user_id,
    )?
    else {
        return Ok(None);
    };
    escrow.run_with_identity(operation).await
}

pub(in crate::units) fn unavailable(
    headers: &HeaderMap,
    cause: ReadError,
) -> axum::response::Response {
    let (status, message) = match cause {
        ReadError::Busy => (
            StatusCode::SERVICE_UNAVAILABLE,
            "Workspace filesystem is busy",
        ),
        ReadError::Storage(cause) => {
            tracing::warn!(error = %cause, "workspace scope lookup failed");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "Workspace scope unavailable",
            )
        }
        ReadError::Worker(cause) => {
            tracing::warn!(error = %cause, "workspace filesystem worker failed");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Workspace filesystem worker failed",
            )
        }
    };
    super::error_response(status, message, headers)
}

pub(super) fn info(id: &str, detail: bool, bm25: bool, skills: bool, read_only: bool) -> Value {
    let mut info = json!({
        "id": id,
        "name": "Scarlett Code Factory Session Workspace",
        "status": "ready",
        "capabilities": {
            "hasFilesystem": true,
            "hasDynamicFilesystem": false,
            "hasSandbox": true,
            "canBM25": bm25,
            "canVector": false,
            "canHybrid": false,
            "hasSkills": skills
        },
        "safety": {"readOnly": read_only}
    });
    if detail {
        info["isWorkspaceConfigured"] = json!(true);
        info["filesystem"] = json!({
            "id": format!("sandbox-fs:{id}"),
            "name": "SandboxFilesystem",
            "provider": "sandbox",
            "status": "ready",
            "readOnly": read_only
        });
    } else {
        info["source"] = json!("mastra");
    }
    info
}

pub(super) async fn discovery(
    storage: &ProjectReads,
    auth: &RequestAuth,
    headers: &HeaderMap,
) -> axum::response::Response {
    let mut entries = storage.sessions.registered_workspaces();
    entries.sort_unstable_by_key(|entry| (entry.binding().link_id, entry.binding().row_id));
    let mut visible = Vec::with_capacity(entries.len());
    for entry in entries {
        let id = entry.binding().key();
        let read_only = !entry.can_write(&auth.user_id);
        match read_entry(storage, auth, entry, super::workspace_skills::configured).await {
            Ok(Some(skills)) => {
                visible.push(info(&id, false, storage.bm25_search, skills, read_only))
            }
            Ok(None) => {}
            Err(cause) => return unavailable(headers, cause),
        }
    }
    native_json(StatusCode::OK, json!({"workspaces": visible}), headers)
}
