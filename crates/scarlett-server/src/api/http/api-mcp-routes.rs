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
        .route("/api/mcp/builtin", get(mcp::handle))
        .route("/api/mcp/v0/servers", any(mcp::handle))
        .route(
            "/api/mcp/v0/servers/{id}",
            any(mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/tools",
            any(mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/mcp",
            any(mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/resources",
            any(mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/events",
            any(mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/tasks",
            any(mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/sse",
            any(mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/tools/{tool_id}",
            any(mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/tools/{tool_id}/execute",
            any(mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/messages",
            any(mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/resources/read",
            any(mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/events/{event_name}/poll",
            any(mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/events/{event_name}/emit",
            any(mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/events/{event_name}/stream",
            any(mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/tasks/find",
            any(mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/tasks/{task_key}/cancel",
            any(mcp::handle),
        )
        .route(
            "/api/mcp/{server_id}/tasks/{task_key}/input",
            any(mcp::handle),
        )
}
