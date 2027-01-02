use std::sync::Arc;

use axum::{Router, routing::any};

use super::*;

pub(super) fn router(integration_readiness: Arc<IntegrationReadiness>) -> Router<Original> {
    let routes = Router::new()
        .route(
            "/web/github/webhook",
            any(route_registry_api::fallback).post(webhooks::github),
        )
        .route(
            "/web/gitlab/webhook",
            any(route_registry_api::fallback).post(webhooks::gitlab),
        )
        .route(
            "/web/gitlab/status",
            integration_readiness.guard("gitlab", any(gitlab::handle)),
        )
        .route(
            "/web/gitlab/projects",
            integration_readiness.guard("gitlab", any(gitlab::handle_projects)),
        )
        .route(
            "/web/gitlab/projects/registration",
            integration_readiness.guard("gitlab", any(gitlab::handle_registration)),
        )
        .route(
            "/web/gitlab/subscriptions",
            integration_readiness.guard("gitlab", any(gitlab::handle_subscriptions)),
        )
        .route(
            "/web/gitlab/issues/{issue_id}",
            integration_readiness.guard("gitlab", any(gitlab::handle_issue)),
        )
        .route(
            "/web/gitlab/projects/{id}/prs/{number}",
            integration_readiness.guard(
                "gitlab",
                any(gitlab::handle_merge_request).patch(gitlab::handle_merge_request_action),
            ),
        )
        .route(
            "/web/gitlab/projects/{id}/pr",
            integration_readiness.guard("gitlab", axum::routing::post(gitlab::handle_merge_request_action)),
        )
        .route(
            "/web/gitlab/projects/{id}/prs/{number}/merge",
            integration_readiness.guard("gitlab", axum::routing::post(gitlab::handle_merge_request_action)),
        )
        .route(
            "/web/gitlab/projects/{id}/prs/{number}/discussions",
            integration_readiness.guard("gitlab", axum::routing::get(gitlab::handle_merge_request_action)
                .post(gitlab::handle_merge_request_action)),
        )
        .route(
            "/web/gitlab/projects/{id}/prs/{number}/pipelines",
            integration_readiness.guard("gitlab", axum::routing::get(gitlab::handle_merge_request_action)
                .post(gitlab::handle_merge_request_action)),
        )
        .route(
            "/web/gitlab/projects/{id}/pipelines/{pipeline}/jobs",
            integration_readiness.guard("gitlab", axum::routing::get(gitlab::handle_merge_request_action)),
        );

    #[cfg(target_os = "linux")]
    let routes = routes
        .route(
            "/web/gitlab/projects/{id}/push",
            integration_readiness.guard("gitlab", axum::routing::post(github_project_reads::git::handle)),
        )
        .route(
            "/web/github/projects/{id}/commit",
            integration_readiness.guard(
                "github",
                axum::routing::post(github_project_reads::git::handle),
            ),
        )
        .route(
            "/web/github/projects/{id}/push",
            integration_readiness.guard(
                "github",
                axum::routing::post(github_project_reads::git::handle),
            ),
        )
        .route(
            "/web/github/projects/{id}/pr",
            integration_readiness.guard(
                "github",
                axum::routing::post(github_project_reads::git::handle),
            ),
        );

    routes
}
