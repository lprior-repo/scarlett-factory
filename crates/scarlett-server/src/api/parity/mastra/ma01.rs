#[cfg(test)]
use axum::Router;

use crate::units::parity::Operation;
#[cfg(test)]
use crate::units::parity::typed501_router_for;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "LIST_AGENTS_ROUTE",
        method: "GET",
        path: "/api/agents",
        slice: "MA01",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "LIST_AGENTS_LIGHT_ROUTE",
        method: "GET",
        path: "/api/agents/list/light",
        slice: "MA01",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_PROVIDERS_ROUTE",
        method: "GET",
        path: "/api/agents/providers",
        slice: "MA01",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_AGENT_BY_ID_ROUTE",
        method: "GET",
        path: "/api/agents/:agentId",
        slice: "MA01",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "CLONE_AGENT_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/clone",
        slice: "MA01",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "EXECUTE_AGENT_TOOL_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/tools/:toolId/execute",
        slice: "MA01",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "UPDATE_AGENT_MODEL_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/model",
        slice: "MA01",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "RESET_AGENT_MODEL_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/model/reset",
        slice: "MA01",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "REORDER_AGENT_MODEL_LIST_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/models/reorder",
        slice: "MA01",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "UPDATE_AGENT_MODEL_IN_MODEL_LIST_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/models/:modelConfigId",
        slice: "MA01",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "ENHANCE_INSTRUCTIONS_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/instructions/enhance",
        slice: "MA01",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_AGENT_TOOL_ROUTE",
        method: "GET",
        path: "/api/agents/:agentId/tools/:toolId",
        slice: "MA01",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "READ_AGENT_PLAN_ROUTE",
        method: "GET",
        path: "/api/agents/:agentId/plans/file",
        slice: "MA01",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_AGENT_SKILL_ROUTE",
        method: "GET",
        path: "/api/agents/:agentId/skills/:skillName",
        slice: "MA01",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
];

#[cfg(test)]
pub(crate) fn router() -> Router {
    typed501_router_for(OPERATIONS)
}

#[cfg(test)]
mod tests {
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;

    use super::{OPERATIONS, router};
    use crate::units::parity::sample_path;

    #[tokio::test]
    async fn every_ma01_operation_reaches_its_typed_slice() -> Result<(), Box<dyn std::error::Error>>
    {
        assert_eq!(OPERATIONS.len(), 14);
        let app = router();
        for operation in OPERATIONS
            .iter()
            .filter(|operation| operation.state == crate::units::parity::State::Typed501)
        {
            let request = Request::builder()
                .method(operation.method)
                .uri(sample_path(operation.path))
                .body(Body::empty())?;
            let response = app.clone().oneshot(request).await?;
            assert_eq!(
                response.status(),
                StatusCode::NOT_IMPLEMENTED,
                "{} {}",
                operation.method,
                operation.path
            );
        }
        Ok(())
    }
}
