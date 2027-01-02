use axum::{
    Router,
    routing::{any, get},
};

use super::*;

pub(super) fn router() -> Router<Original> {
    Router::new()
        .route("/api/mcp", any(super::builtin_mcp::handle))
        .route(
            "/.well-known/oauth-protected-resource",
            get(super::builtin_mcp::handle),
        )
        .route(
            "/.well-known/oauth-protected-resource/api/mcp",
            get(super::builtin_mcp::handle),
        )
        .route(
            "/api/mcp/server-card",
            any(super::builtin_mcp::card::handle),
        )
        .route("/api/mcp/builtin", get(factory_scarlett_api_mcp::handle))
        .route("/api/mcp/v0/servers", any(factory_scarlett_api_mcp::handle))
        .route(
            "/api/mcp/v0/servers/{id}",
            any(factory_scarlett_api_mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/tools",
            any(factory_scarlett_api_mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/mcp",
            any(factory_scarlett_api_mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/resources",
            any(factory_scarlett_api_mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/events",
            any(factory_scarlett_api_mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/tasks",
            any(factory_scarlett_api_mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/sse",
            any(factory_scarlett_api_mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/tools/{tool_id}",
            any(factory_scarlett_api_mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/tools/{tool_id}/execute",
            any(factory_scarlett_api_mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/messages",
            any(factory_scarlett_api_mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/resources/read",
            any(factory_scarlett_api_mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/events/{event_name}/poll",
            any(factory_scarlett_api_mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/events/{event_name}/emit",
            any(factory_scarlett_api_mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/events/{event_name}/stream",
            any(factory_scarlett_api_mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/tasks/find",
            any(factory_scarlett_api_mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/tasks/{task_key}/cancel",
            any(factory_scarlett_api_mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/tasks/{task_key}/input",
            any(factory_scarlett_api_mcp::handle),
        )
}
