use axum::{Router, routing::any};

use super::*;

pub(super) const CMS_ENABLED: bool = true;

pub(super) fn router() -> Router<Original> {
    Router::new()
        .route(
            "/api/stored/agents",
            any(factory_scarlett_api_stored_agents::handle),
        )
        .route(
            "/api/stored/agents/{*path}",
            any(factory_scarlett_api_stored_agents::handle),
        )
        .route(
            "/api/stored/mcp-clients",
            any(factory_scarlett_api_stored_resources::handle),
        )
        .route(
            "/api/stored/mcp-clients/{*path}",
            any(factory_scarlett_api_stored_resources::handle),
        )
        .route(
            "/api/stored/prompt-blocks",
            any(factory_scarlett_api_stored_resources::handle),
        )
        .route(
            "/api/stored/prompt-blocks/{*path}",
            any(factory_scarlett_api_stored_resources::handle),
        )
        .route(
            "/api/stored/scorers",
            any(factory_scarlett_api_stored_resources::handle),
        )
        .route(
            "/api/stored/scorers/{*path}",
            any(factory_scarlett_api_stored_resources::handle),
        )
        .route(
            "/api/stored/skills",
            any(factory_scarlett_api_stored_extra::handle),
        )
        .route(
            "/api/stored/skills/{*path}",
            any(factory_scarlett_api_stored_extra::handle),
        )
        .route(
            "/api/stored/workflows",
            any(factory_scarlett_api_stored_extra::handle),
        )
        .route(
            "/api/stored/workflows/{*path}",
            any(factory_scarlett_api_stored_extra::handle),
        )
        .route(
            "/api/stored/workspaces",
            any(factory_scarlett_api_stored_extra::handle),
        )
        .route(
            "/api/stored/workspaces/{*path}",
            any(factory_scarlett_api_stored_extra::handle),
        )
}
