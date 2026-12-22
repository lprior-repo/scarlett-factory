use axum::{Router, routing::any};

use super::*;

pub(super) fn router() -> Router<Original> {
    Router::new().route(
        "/web/telemetry/activity",
        any(factory_telemetry_activity::handle),
    )
}
