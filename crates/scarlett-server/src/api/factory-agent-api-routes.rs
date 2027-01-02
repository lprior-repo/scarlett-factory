use axum::{
    Router,
    routing::{any, get, post},
};

use super::*;

pub(super) fn router() -> Router<Original> {
    Router::new()
        .route(
            "/api/agents/{agent_id}/threads/{thread_id}/objective",
            any(factory_route_registry::fallback)
                .get(agent_reads::objective)
                .put(agent_objective::handle)
                .patch(agent_objective::handle)
                .delete(agent_objective::handle),
        )
        .route(
            "/api/agents/{agent_id}/suspended-runs",
            get(agent_reads::suspended_runs),
        )
        .route("/browser/{agent_id}/stream", get(browser::stream))
        .route(
            "/api/agents/{agent_id}/browser/session",
            get(browser::session),
        )
        .route("/api/agents/{agent_id}/browser/close", post(browser::close))
        .route(
            "/api/agents/{agent_id}/browser/stream-ticket",
            post(browser::ticket),
        )
        .route(
            "/api/agents/{agent_id}/generate",
            any(factory_scarlett_api_agent_generate::handle),
        )
        .route(
            "/api/agents/{agent_id}/signals",
            post(factory_scarlett_api_agent_generate::handle),
        )
        .route(
            "/api/agents/{agent_id}/observe",
            post(factory_agent_lifecycle_routes::handle),
        )
        .route(
            "/api/agents/{agent_id}/recover",
            post(factory_agent_lifecycle_routes::handle),
        )
        .route(
            "/api/agents/{agent_id}/stream",
            any(factory_scarlett_api_agent_generate::handle),
        )
        .route(
            "/api/agents/{agent_id}/stream/ui",
            any(factory_scarlett_api_agent_generate::handle),
        )
        .route(
            "/api/agents/{agent_id}/approve-tool-call",
            post(factory_scarlett_api_agent_generate::approval::decide_native),
        )
        .route(
            "/api/agents/{agent_id}/decline-tool-call",
            post(factory_scarlett_api_agent_generate::approval::decide_native),
        )
        .route(
            "/api/agents/{agent_id}/approve-tool-call-generate",
            post(factory_scarlett_api_agent_generate::approval::decide_native),
        )
        .route(
            "/api/agents/{agent_id}/decline-tool-call-generate",
            post(factory_scarlett_api_agent_generate::approval::decide_native),
        )
        .route(
            "/api/agents/{agent_id}/network",
            any(factory_scarlett_api_agent_generate::network::handle),
        )
        .route(
            "/api/agents/{agent_id}/network/approval",
            post(factory_scarlett_api_agent_generate::network::decide),
        )
        .route(
            "/api/agents/{agent_id}/approve-network-tool-call",
            post(factory_scarlett_api_agent_generate::network::decide),
        )
        .route(
            "/api/agents/{agent_id}/decline-network-tool-call",
            post(factory_scarlett_api_agent_generate::network::decide),
        )
}
