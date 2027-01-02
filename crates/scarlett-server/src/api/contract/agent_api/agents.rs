use axum::{
    Router,
    middleware::from_fn,
    routing::{any, post},
};

use crate::units::{
    Original, agents, stored_agents, contract::Operation,
};

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_AGENTS_ROUTE",
        method: "GET",
        path: "/api/agents",
        slice: "MA01",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_AGENTS_LIGHT_ROUTE",
        method: "GET",
        path: "/api/agents/list/light",
        slice: "MA01",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_PROVIDERS_ROUTE",
        method: "GET",
        path: "/api/agents/providers",
        slice: "MA01",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_AGENT_BY_ID_ROUTE",
        method: "GET",
        path: "/api/agents/:agentId",
        slice: "MA01",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "CLONE_AGENT_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/clone",
        slice: "MA01",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "EXECUTE_AGENT_TOOL_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/tools/:toolId/execute",
        slice: "MA01",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "UPDATE_AGENT_MODEL_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/model",
        slice: "MA01",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "RESET_AGENT_MODEL_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/model/reset",
        slice: "MA01",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "REORDER_AGENT_MODEL_LIST_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/models/reorder",
        slice: "MA01",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "UPDATE_AGENT_MODEL_IN_MODEL_LIST_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/models/:modelConfigId",
        slice: "MA01",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "ENHANCE_INSTRUCTIONS_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/instructions/enhance",
        slice: "MA01",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_AGENT_TOOL_ROUTE",
        method: "GET",
        path: "/api/agents/:agentId/tools/:toolId",
        slice: "MA01",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "READ_AGENT_PLAN_ROUTE",
        method: "GET",
        path: "/api/agents/:agentId/plans/file",
        slice: "MA01",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_AGENT_SKILL_ROUTE",
        method: "GET",
        path: "/api/agents/:agentId/skills/:skillName",
        slice: "MA01",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
];

pub(crate) fn router() -> Router<Original> {
    scoped_router(
        Router::new()
            .route("/api/agents", any(agents::list_agents))
            .route(
                "/api/agents/list/light",
                any(agents::list_agents_light),
            )
            .route(
                "/api/agents/{agent_id}/model",
                post(stored_agents::models::handle),
            )
            .route(
                "/api/agents/{agent_id}/model/reset",
                post(stored_agents::models::handle),
            )
            .route(
                "/api/agents/{agent_id}/models/reorder",
                post(stored_agents::models::handle),
            )
            .route(
                "/api/agents/{agent_id}/models/{model_config_id}",
                post(stored_agents::models::handle),
            )
            .route(
                "/api/agents/{agent_id}/clone",
                post(stored_agents::clone_agent),
            )
            .route(
                "/api/agents/providers",
                any(agents::list_agent_providers),
            )
            .route(
                "/api/agents/{agent_id}/instructions/enhance",
                any(agents::enhance_instructions),
            )
            .route(
                "/api/agents/{agent_id}",
                any(agents::get_agent),
            )
            .route(
                "/api/agents/{agent_id}/plans/file",
                any(agents::get_agent_plan),
            )
            .route(
                "/api/agents/{agent_id}/skills/{skill_name}",
                any(agents::get_agent_skill),
            )
            .route(
                "/api/agents/{agent_id}/tools/{tool_id}",
                any(agents::get_agent_tool),
            )
            .route(
                "/api/agents/{agent_id}/tools/{tool_id}/execute",
                any(agents::execute_agent_tool),
            ),
    )
}

fn scoped_router(router: Router<Original>) -> Router<Original> {
    router.route_layer(from_fn(super::stored_scope::StoredScope::resolve))
}

#[cfg(test)]
mod tests {
    use axum::{
        Router,
        body::Body,
        http::{Request, StatusCode},
    };
    use tower::ServiceExt as _;

    use super::OPERATIONS;
    use crate::units::contract::{sample_path, typed501_router_for};

    #[tokio::test]
    async fn implemented_operations_remain_on_their_existing_handlers()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(OPERATIONS.len(), 14);
        let app: Router = typed501_router_for(OPERATIONS);
        for operation in OPERATIONS {
            let request = Request::builder()
                .method(operation.method)
                .uri(sample_path(operation.path))
                .body(Body::empty())?;
            let response = app.clone().oneshot(request).await?;
            assert_eq!(
                response.status(),
                StatusCode::NOT_FOUND,
                "{} {}",
                operation.method,
                operation.path
            );
        }
        Ok(())
    }
}
