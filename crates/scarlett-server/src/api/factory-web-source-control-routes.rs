use axum::{Router, routing::{any, post}};

use super::*;

pub(super) fn router() -> Router<Original> {
    Router::new()
        .route(
            "/web/source-control/projects/{id}/settings",
            any(factory_route_registry::fallback)
                .get(source_control_settings_or_original)
                .post(source_control_settings_write_or_original),
        )
        .route(
            "/web/source-control/projects/{id}/sessions",
            any(factory_route_registry::fallback)
                .get(factory_source_control_sessions::source_control_sessions)
                .post(factory_source_control_sessions::create_source_control_session),
        )
}
