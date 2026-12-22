use axum::{Router, routing::any};

use super::*;

pub(super) fn stream_router() -> Router<Original> {
    Router::new().route(
        "/api/background-tasks/stream",
        any(factory_scarlett_api_background_tasks::handle),
    )
}
