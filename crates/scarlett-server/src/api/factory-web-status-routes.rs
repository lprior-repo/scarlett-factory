use std::sync::Arc;

use axum::{
    Router,
    routing::{any, get},
};

use super::*;

pub(super) fn router(integration_readiness: Arc<IntegrationReadiness>) -> Router<Original> {
    Router::new()
        .route("/web/fs/list", any(factory_workspace_fs::handle))
        .route("/web/artifacts/list", any(factory_workspace_fs::handle))
        .route(
            "/web/workspace/rendered/list",
            any(factory_workspace_fs::handle),
        )
        .route("/web/workspace/changes", any(factory_workspace_fs::handle))
        .route(
            "/web/workspace/changes/patches",
            any(factory_workspace_fs::handle),
        )
        .route("/web/workspace/tree", any(factory_workspace_fs::handle))
        .route("/web/workspace/files", any(factory_workspace_fs::handle))
        .route("/web/workspace/file", any(factory_workspace_fs::handle))
        .route("/web/codebase/resolve", any(factory_workspace_fs::handle))
        .route("/web/config/versions", any(factory_status_voice::handle))
        .route(
            "/web/config/session-model",
            any(factory_model_preferences::handle),
        )
        .route(
            "/web/linear/status",
            any(factory_intake_reads::linear_status_route),
        )
        .route(
            "/web/github/status",
            integration_readiness.guard("github", any(factory_status_voice::handle)),
        )
        .route(
            "/web/github/repos",
            integration_readiness.guard(
                "github",
                any(factory_route_registry::fallback).get(factory_github_repos::handle),
            ),
        )
        .route(
            "/web/github/pat",
            integration_readiness.guard("github", any(factory_github_pat::handle)),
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
        .route("/web/status", any(factory_status_voice::handle))
        .route("/web/voice/settings", any(factory_status_voice::handle))
}
