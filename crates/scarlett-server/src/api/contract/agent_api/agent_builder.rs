#[cfg(test)]
use axum::Router;

use crate::units::contract::Operation;
#[cfg(test)]
use crate::units::contract::typed501_router_for;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_EDITOR_BUILDER_SETTINGS_ROUTE",
        method: "GET",
        path: "/api/editor/builder/settings",
        slice: "MA05",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_WORKFLOW_BUILDER_SETTINGS_ROUTE",
        method: "GET",
        path: "/api/editor/workflow-builder/settings",
        slice: "MA05",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "STREAM_WORKFLOW_BUILDER_ROUTE",
        method: "POST",
        path: "/api/editor/workflow-builder/stream",
        slice: "MA05",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_EDITOR_BUILDER_AVAILABLE_MODELS_ROUTE",
        method: "GET",
        path: "/api/editor/builder/models/available",
        slice: "MA05",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_INFRASTRUCTURE_STATUS_ROUTE",
        method: "GET",
        path: "/api/editor/builder/infrastructure",
        slice: "MA05",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_BUILDER_REGISTRIES_ROUTE",
        method: "GET",
        path: "/api/editor/builder/registries",
        slice: "MA05",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "BUILDER_REGISTRY_SEARCH_ROUTE",
        method: "GET",
        path: "/api/editor/builder/registries/:registryId/search",
        slice: "MA05",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "BUILDER_REGISTRY_POPULAR_ROUTE",
        method: "GET",
        path: "/api/editor/builder/registries/:registryId/popular",
        slice: "MA05",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "BUILDER_REGISTRY_PREVIEW_ROUTE",
        method: "GET",
        path: "/api/editor/builder/registries/:registryId/preview",
        slice: "MA05",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "BUILDER_REGISTRY_INSTALL_ROUTE",
        method: "POST",
        path: "/api/editor/builder/registries/:registryId/install",
        slice: "MA05",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_AGENT_BUILDER_ACTIONS_ROUTE",
        method: "GET",
        path: "/api/agent-builder",
        slice: "MA05",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_AGENT_BUILDER_ACTION_BY_ID_ROUTE",
        method: "GET",
        path: "/api/agent-builder/:actionId",
        slice: "MA05",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_AGENT_BUILDER_ACTION_RUNS_ROUTE",
        method: "GET",
        path: "/api/agent-builder/:actionId/runs",
        slice: "MA05",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_AGENT_BUILDER_ACTION_RUN_BY_ID_ROUTE",
        method: "GET",
        path: "/api/agent-builder/:actionId/runs/:runId",
        slice: "MA05",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "CREATE_AGENT_BUILDER_ACTION_RUN_ROUTE",
        method: "POST",
        path: "/api/agent-builder/:actionId/create-run",
        slice: "MA05",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "STREAM_AGENT_BUILDER_ACTION_ROUTE",
        method: "POST",
        path: "/api/agent-builder/:actionId/stream",
        slice: "MA05",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "STREAM_LEGACY_AGENT_BUILDER_ACTION_ROUTE",
        method: "POST",
        path: "/api/agent-builder/:actionId/stream-legacy",
        slice: "MA05",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "START_ASYNC_AGENT_BUILDER_ACTION_ROUTE",
        method: "POST",
        path: "/api/agent-builder/:actionId/start-async",
        slice: "MA05",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "START_AGENT_BUILDER_ACTION_RUN_ROUTE",
        method: "POST",
        path: "/api/agent-builder/:actionId/start",
        slice: "MA05",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "OBSERVE_STREAM_AGENT_BUILDER_ACTION_ROUTE",
        method: "POST",
        path: "/api/agent-builder/:actionId/observe",
        slice: "MA05",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "OBSERVE_STREAM_LEGACY_AGENT_BUILDER_ACTION_ROUTE",
        method: "POST",
        path: "/api/agent-builder/:actionId/observe-stream-legacy",
        slice: "MA05",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "RESUME_ASYNC_AGENT_BUILDER_ACTION_ROUTE",
        method: "POST",
        path: "/api/agent-builder/:actionId/resume-async",
        slice: "MA05",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "RESUME_NO_WAIT_AGENT_BUILDER_ACTION_ROUTE",
        method: "POST",
        path: "/api/agent-builder/:actionId/resume-no-wait",
        slice: "MA05",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "RESUME_AGENT_BUILDER_ACTION_ROUTE",
        method: "POST",
        path: "/api/agent-builder/:actionId/resume",
        slice: "MA05",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "RESUME_STREAM_AGENT_BUILDER_ACTION_ROUTE",
        method: "POST",
        path: "/api/agent-builder/:actionId/resume-stream",
        slice: "MA05",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "CANCEL_AGENT_BUILDER_ACTION_RUN_ROUTE",
        method: "POST",
        path: "/api/agent-builder/:actionId/runs/:runId/cancel",
        slice: "MA05",
        state: crate::units::contract::State::Legacy,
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
    use crate::units::contract::sample_path;

    #[tokio::test]
    async fn every_contract_operation_reaches_its_typed_slice()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(OPERATIONS.len(), 26);
        let app = router();
        for operation in OPERATIONS
            .iter()
            .filter(|operation| operation.state == crate::units::contract::State::Typed501)
        {
            let request = Request::builder()
                .extension(crate::connection_metadata::loopback())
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
