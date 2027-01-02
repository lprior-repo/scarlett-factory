use axum::{Router, routing::any};

use super::*;

pub(super) fn stream_router() -> Router<Original> {
    Router::new().route(
        "/api/background-tasks/stream",
        any(schedules::handle),
    )
}
