use axum::{
    Router,
    middleware::from_fn,
    routing::{any, get, post},
};

use super::*;

#[path = "api-builder-routes/native_flow.rs"]
mod native_flow;

pub(super) fn router() -> Router<Original> {
    let workspace_routes = Router::new()
        .route(
            "/api/workspaces",
            any(workspaces::handle),
        )
        .route(
            "/api/workspaces/{workspace_id}",
            any(workspaces::handle),
        )
        .route(
            "/api/workspaces/{workspace_id}/{*rest}",
            any(workspaces::handle),
        )
        .route_layer(from_fn(contract::agent_api::stored_scope::StoredScope::resolve));
    Router::new()
        .route("/api/flow/{project}/preview", post(native_flow::preview))
        .route(
            "/api/flow/{project}/runs",
            get(native_flow::list).post(native_flow::start),
        )
        .route("/api/flow/{project}/runs/{run}", get(native_flow::inspect))
        .route("/api/flow/{project}/runs/{run}/replay", get(native_flow::replay))
        .route("/api/flow/{project}/runs/{run}/compare", post(native_flow::compare))
        .route("/api/flow/{project}/runs/{run}/pause", post(native_flow::pause))
        .route("/api/flow/{project}/runs/{run}/resume", post(native_flow::resume))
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
        .route("/api/tools", any(agents::list_tools))
        .route(
            "/api/tools/{tool_id}/execute",
            any(agents::execute_tool),
        )
        .route(
            "/api/tools/{tool_id}",
            any(agents::get_tool),
        )
        .route(
            "/api/workflows",
            any(workflows::handle),
        )
        .route(
            "/api/workflows/{*path}",
            any(workflows::handle),
        )
        .merge(workspace_routes)
}
