use axum::{Router, routing::any};

use super::*;

pub(super) fn router() -> Router<Original> {
    Router::new()
        .route(
            "/api/.well-known/{agent_id}/agent-card.json",
            any(factory_scarlett_api_mcp::handle),
        )
        .route("/api/a2a/{agent_id}", any(factory_scarlett_api_a2a::handle))
        .route("/api/agents", any(factory_scarlett_api_agents::list_agents))
}
