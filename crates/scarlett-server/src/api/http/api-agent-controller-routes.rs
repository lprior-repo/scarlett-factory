use axum::{Router, routing::any};

use super::*;

pub(super) fn router() -> Router<Original> {
    Router::new()
        .route(
            "/api/agent-controller",
            any(agent_controller::handle),
        )
        .route(
            "/api/agent-controller/{*path}",
            any(agent_controller::handle),
        )
}
