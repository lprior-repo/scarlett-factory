use axum::{Router, routing::any};
use sqlx::PgPool;

use super::*;

pub(super) fn router(_pool: &PgPool) -> Router<Original> {
    Router::new()
        .route(
            "/api/memory/configurations",
            axum::routing::get(memory_catalogue::list_configurations),
        )
        .route(
            "/api/memory/threads",
            any(memory::handle),
        )
        .route(
            "/api/memory/threads/{thread_id}",
            any(memory::handle),
        )
        .route(
            "/api/memory/{*path}",
            any(memory::handle),
        )
}
