#[cfg(test)]
use axum::Router;

use crate::units::contract::Operation;
#[cfg(test)]
use crate::units::contract::typed501_router_for;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "PREPARE_AGENT_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/prepare",
        slice: "agent-preparation",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GENERATE_AGENT_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/generate",
        slice: "MA02",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GENERATE_AGENT_VNEXT_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/generate/vnext",
        slice: "MA02",
        state: crate::units::contract::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "STREAM_GENERATE_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/stream",
        slice: "MA02",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "STREAM_UNTIL_IDLE_GENERATE_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/stream-until-idle",
        slice: "MA02",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "STREAM_GENERATE_VNEXT_DEPRECATED_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/stream/vnext",
        slice: "MA02",
        state: crate::units::contract::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "OBSERVE_AGENT_STREAM_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/observe",
        slice: "MA02",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "APPROVE_TOOL_CALL_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/approve-tool-call",
        slice: "MA02",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "SEND_TOOL_APPROVAL_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/send-tool-approval",
        slice: "MA02",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_SUSPENDED_RUNS_ROUTE",
        method: "GET",
        path: "/api/agents/:agentId/suspended-runs",
        slice: "MA02",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "DECLINE_TOOL_CALL_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/decline-tool-call",
        slice: "MA02",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "RESUME_STREAM_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/resume-stream",
        slice: "MA02",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "RECOVER_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/recover",
        slice: "MA02",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "APPROVE_TOOL_CALL_GENERATE_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/approve-tool-call-generate",
        slice: "MA02",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "DECLINE_TOOL_CALL_GENERATE_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/decline-tool-call-generate",
        slice: "MA02",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "APPROVE_NETWORK_TOOL_CALL_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/approve-network-tool-call",
        slice: "MA02",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "DECLINE_NETWORK_TOOL_CALL_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/decline-network-tool-call",
        slice: "MA02",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "RESUME_STREAM_UNTIL_IDLE_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/resume-stream-until-idle",
        slice: "MA02",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "STREAM_NETWORK_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/network",
        slice: "MA02",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "STREAM_VNEXT_DEPRECATED_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/streamVNext",
        slice: "MA02",
        state: crate::units::contract::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "STREAM_UI_MESSAGE_VNEXT_DEPRECATED_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/stream/vnext/ui",
        slice: "MA02",
        state: crate::units::contract::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "STREAM_UI_MESSAGE_DEPRECATED_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/stream/ui",
        slice: "MA02",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GENERATE_LEGACY_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/generate-legacy",
        slice: "MA02",
        state: crate::units::contract::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "STREAM_GENERATE_LEGACY_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/stream-legacy",
        slice: "MA02",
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
        assert!(OPERATIONS.iter().any(|operation| operation.method == "POST" && operation.path == "/api/agents/:agentId/prepare"));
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
