use axum::{
    Router,
    middleware::from_fn,
    routing::{any, get, post},
};

use super::*;

#[path = "factory-api-builder-routes/native_flow.rs"]
mod native_flow;

pub(super) fn router() -> Router<Original> {
    let workspace_routes = Router::new()
        .route(
            "/api/workspaces",
            any(factory_scarlett_api_workspaces::handle),
        )
        .route(
            "/api/workspaces/{workspace_id}",
            any(factory_scarlett_api_workspaces::handle),
        )
        .route(
            "/api/workspaces/{workspace_id}/{*rest}",
            any(factory_scarlett_api_workspaces::handle),
        )
        .route_layer(from_fn(parity::mastra::stored_scope::StoredScope::resolve));
    Router::new()
        .route("/api/flow/{project}/preview", post(native_flow::preview))
        .route(
            "/api/flow/{project}/runs",
            get(native_flow::list).post(native_flow::start),
        )
        .route("/api/flow/{project}/runs/{run}", get(native_flow::inspect))
        .route(
            "/api/flow/{project}/runs/{run}/cancel",
            post(native_flow::cancel),
        )
        .route(
            "/api/flow/{project}/runs/{run}/answer",
            post(native_flow::answer),
        )
        .route(
            "/api/flow/{project}/runs/{run}/diagram",
            get(native_flow::diagram),
        )
        .route("/api/tools", any(factory_scarlett_api_agents::list_tools))
        .route(
            "/api/tools/{tool_id}/execute",
            any(factory_scarlett_api_agents::execute_tool),
        )
        .route(
            "/api/tools/{tool_id}",
            any(factory_scarlett_api_agents::get_tool),
        )
        .route(
            "/api/workflows",
            any(factory_scarlett_api_workflows::handle),
        )
        .route(
            "/api/workflows/{*path}",
            any(factory_scarlett_api_workflows::handle),
        )
        .merge(workspace_routes)
}
