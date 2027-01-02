use axum::{Router, routing::any};

use super::*;

pub(super) fn router() -> Router<Original> {
    Router::new().route(
        "/web/telemetry/activity",
        any(telemetry_activity::handle),
    )
}
