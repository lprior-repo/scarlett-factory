use axum::{Router, routing::any};

use super::*;

pub(super) fn router() -> Router<Original> {
    Router::new()
        .route(
            "/api/auth/capabilities",
            any(factory_scarlett_api_auth::capabilities),
        )
        .route("/api/auth/me", any(factory_scarlett_api_auth::current_user))
        .route(
            "/auth/me",
            any(factory_scarlett_api_auth::deployer_current_user),
        )
        .route(
            "/auth/github/connect",
            axum::routing::get(factory_scarlett_api_auth::github_connect),
        )
        .route(
            "/auth/github/callback",
            axum::routing::get(factory_scarlett_api_auth::github_callback),
        )
        .route(
            "/auth/gitlab/connect",
            axum::routing::get(
                |Extension(storage): Extension<ProjectReads>, request: Request| async move {
                    factory_gitlab_oauth::connect(storage, request).await
                },
            ),
        )
        .route(
            "/auth/gitlab/callback",
            axum::routing::get(
                |Extension(storage): Extension<ProjectReads>, request: Request| async move {
                    factory_gitlab_oauth::callback(storage, request).await
                },
            ),
        )
}

pub(super) fn channel_routes() -> Router<Original> {
    Router::new()
        .route(
            "/api/channels/platforms",
            any(factory_scarlett_api_auth::platforms),
        )
        .route(
            "/api/channels/{platform}/installations",
            any(factory_scarlett_api_auth::installations),
        )
}

pub(super) fn fallback_routes() -> Router<Original> {
    Router::new()
        .route(
            "/api/auth/{*path}",
            any(factory_scarlett_api_auth::unconfigured_auth),
        )
        .route(
            "/api/channels/{platform}/connect",
            any(factory_scarlett_api_auth::channel_action),
        )
        .route(
            "/api/channels/{platform}/{agent_id}/reconcile",
            any(factory_scarlett_api_auth::channel_action),
        )
        .route(
            "/api/channels/{platform}/{agent_id}/disconnect",
            any(factory_scarlett_api_auth::channel_action),
        )
        .route("/api/v1/{*path}", any(factory_scarlett_api_auth::v1_routes))
}
