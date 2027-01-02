use std::sync::Arc;

use axum::{
    Router,
    routing::{any, get},
};

use super::*;

pub(super) fn router(integration_readiness: Arc<IntegrationReadiness>) -> Router<Original> {
    Router::new()
        .route("/web/fs/list", any(workspace_fs_api::handle))
        .route("/web/artifacts/list", any(workspace_fs_api::handle))
        .route(
            "/web/workspace/rendered/list",
            any(workspace_fs_api::handle),
        )
        .route("/web/workspace/changes", any(workspace_fs_api::handle))
        .route(
            "/web/workspace/changes/patches",
            any(workspace_fs_api::handle),
        )
        .route("/web/workspace/tree", any(workspace_fs_api::handle))
        .route("/web/workspace/files", any(workspace_fs_api::handle))
        .route("/web/workspace/file", any(workspace_fs_api::handle))
        .route("/web/codebase/resolve", any(workspace_fs_api::handle))
        .route("/web/config/versions", any(status_voice::handle))
        .route(
            "/web/config/session-model",
            any(model_preferences::handle),
        )
        .route(
            "/web/linear/status",
            any(intake_reads::linear_status_route),
        )
        .route(
            "/web/github/status",
            integration_readiness.guard("github", any(status_voice::handle)),
        )
        .route(
            "/web/github/repos",
            integration_readiness.guard(
                "github",
                any(route_registry_api::fallback).get(github_repos::handle),
            ),
        )
        .route(
            "/web/github/pat",
            integration_readiness.guard("github", any(github_pat::handle)),
        )
        .route(
            "/web/github/pat/test",
            integration_readiness.guard("github", axum::routing::post(github_pat::test_connection)),
        )
        .route(
            "/web/github/subscriptions",
            integration_readiness.guard("github", get(github_subscriptions::handle)),
        )
        .route(
            "/web/github/projects/{id}/issues/{number}",
            integration_readiness.guard("github", get(github_project_reads::handle)),
        )
        .route(
            "/web/github/projects/{id}/prs/{number}",
            integration_readiness.guard("github", get(github_project_reads::handle)),
        )
        .route("/web/status", any(status_voice::handle))
        .route("/web/voice/settings", any(status_voice::handle))
}
