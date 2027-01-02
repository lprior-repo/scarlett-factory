use axum::{Router, routing::any};

use super::*;

pub(super) fn router() -> Router<Original> {
    Router::new()
        .route(
            "/web/source-control/projects/{id}/settings",
            any(route_registry_api::fallback)
                .get(source_control_settings_or_original)
                .post(source_control_settings_write_or_original),
        )
        .route(
            "/web/source-control/projects/{id}/sessions",
            any(route_registry_api::fallback)
                .get(source_control_sessions::source_control_sessions)
                .post(source_control_sessions::create_source_control_session),
        )
}
