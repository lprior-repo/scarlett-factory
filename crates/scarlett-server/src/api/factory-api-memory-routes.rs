use axum::{Router, routing::any};

use super::*;

pub(super) fn router() -> Router<Original> {
    Router::new()
        .route(
            "/api/memory/threads",
            any(factory_scarlett_api_memory::handle),
        )
        .route(
            "/api/memory/threads/{thread_id}",
            any(factory_scarlett_api_memory::handle),
        )
        .route(
            "/api/memory/{*path}",
            any(factory_scarlett_api_memory::handle),
        )
}
