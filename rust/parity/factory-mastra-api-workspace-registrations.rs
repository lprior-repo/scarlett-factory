use axum::http::{HeaderMap, StatusCode};
use dev::session_runtime::workspace_registration::WorkspaceLease;
use serde_json::{Value, json};

use super::{ProjectReads, native_json};
use crate::units::factory_request_auth::RequestAuth;

pub(super) async fn authorized(
    storage: &ProjectReads,
    auth: &RequestAuth,
    id: &str,
) -> Result<Option<WorkspaceLease>, sqlx::Error> {
    let Some(registration) = storage.sessions.registered_workspace(id) else {
        return Ok(None);
    };
    registration.authorize(&storage.pool, storage.integrations, &auth.org_id, &auth.user_id).await
}

pub(super) fn unavailable(headers: &HeaderMap, cause: sqlx::Error) -> axum::response::Response {
    tracing::warn!(error = %cause, "workspace scope lookup failed");
    native_json(StatusCode::SERVICE_UNAVAILABLE, json!({"error": "Workspace scope unavailable"}), headers)
}

pub(super) fn info(id: &str, detail: bool) -> Value {
    let mut info = json!({
        "id": id,
        "name": "Mastra Code Factory Session Workspace",
        "status": "ready",
        "capabilities": {
            "hasFilesystem": true,
            "hasDynamicFilesystem": false,
            "hasSandbox": true,
            "canBM25": false,
            "canVector": false,
            "canHybrid": false,
            "hasSkills": false
        },
        "safety": {"readOnly": false}
    });
    if detail {
        info["isWorkspaceConfigured"] = json!(true);
        info["filesystem"] = json!({
            "id": format!("sandbox-fs:{id}"),
            "name": "SandboxFilesystem",
            "provider": "sandbox",
            "status": "ready",
            "readOnly": false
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
        let Ok(slot) = super::filesystem::IO_SLOTS.try_acquire() else {
            return native_json(StatusCode::SERVICE_UNAVAILABLE, json!({"error": "Workspace filesystem is busy"}), headers);
        };
        let Some(lease) = (match authorized(storage, auth, &id).await {
            Ok(lease) => lease,
            Err(cause) => return unavailable(headers, cause),
        }) else {
            continue;
        };
        match tokio::task::spawn_blocking(move || {
            let _slot = slot;
            lease.with_checkout(|_| ()).is_some()
        }).await {
            Ok(true) => visible.push(info(&id, false)),
            Ok(false) => {},
            Err(_) => return native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error": "Workspace filesystem worker failed"}), headers),
        }
    }
    native_json(StatusCode::OK, json!({"workspaces": visible}), headers)
}
