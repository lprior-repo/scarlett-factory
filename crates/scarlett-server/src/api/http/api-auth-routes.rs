use axum::{Router, routing::any};

use super::*;

pub(super) fn router() -> Router<Original> {
    Router::new()
        .route(
            "/auth/me",
            any(auth::deployer_current_user),
        )
        .route(
            "/auth/local-capabilities",
            any(auth::local_capabilities),
        )
        .route(
            "/auth/github/connect",
            axum::routing::get(auth::github_connect),
        )
        .route(
            "/auth/github/callback",
            axum::routing::get(auth::github_callback),
        )
        .route(
            "/auth/gitlab/connect",
            axum::routing::get(
                |Extension(storage): Extension<ProjectReads>, request: Request| async move {
                    gitlab_oauth::connect(storage, request).await
                },
            ),
        )
        .route(
            "/auth/gitlab/callback",
            axum::routing::get(
                |Extension(storage): Extension<ProjectReads>, request: Request| async move {
                    gitlab_oauth::callback(storage, request).await
                },
            ),
        )
        .route(
            "/auth/gitlab/test",
            axum::routing::post(
                |Extension(storage): Extension<ProjectReads>, request: Request| async move {
                    gitlab_oauth::test_connection(storage, request).await
                },
            ),
        )
        .route(
            "/auth/gitlab/disconnect",
            axum::routing::post(
                |Extension(storage): Extension<ProjectReads>, request: Request| async move {
                    gitlab_oauth::disconnect(storage, request).await
                },
            ),
        )
}

pub(super) fn fallback_routes() -> Router<Original> {
    Router::new().route(
        "/api/auth/{*path}",
        any(auth::unconfigured_auth),
    )
}
