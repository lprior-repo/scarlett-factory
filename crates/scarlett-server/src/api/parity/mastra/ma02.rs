#[cfg(test)]
use axum::Router;

use crate::units::parity::Operation;
#[cfg(test)]
use crate::units::parity::typed501_router_for;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GENERATE_AGENT_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/generate",
        slice: "MA02",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GENERATE_AGENT_VNEXT_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/generate/vnext",
        slice: "MA02",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "STREAM_GENERATE_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/stream",
        slice: "MA02",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "STREAM_UNTIL_IDLE_GENERATE_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/stream-until-idle",
        slice: "MA02",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "STREAM_GENERATE_VNEXT_DEPRECATED_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/stream/vnext",
        slice: "MA02",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "OBSERVE_AGENT_STREAM_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/observe",
        slice: "MA02",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "APPROVE_TOOL_CALL_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/approve-tool-call",
        slice: "MA02",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "SEND_TOOL_APPROVAL_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/send-tool-approval",
        slice: "MA02",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "LIST_SUSPENDED_RUNS_ROUTE",
        method: "GET",
        path: "/api/agents/:agentId/suspended-runs",
        slice: "MA02",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "DECLINE_TOOL_CALL_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/decline-tool-call",
        slice: "MA02",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "RESUME_STREAM_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/resume-stream",
        slice: "MA02",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "RECOVER_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/recover",
        slice: "MA02",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "APPROVE_TOOL_CALL_GENERATE_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/approve-tool-call-generate",
        slice: "MA02",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "DECLINE_TOOL_CALL_GENERATE_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/decline-tool-call-generate",
        slice: "MA02",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "APPROVE_NETWORK_TOOL_CALL_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/approve-network-tool-call",
        slice: "MA02",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "DECLINE_NETWORK_TOOL_CALL_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/decline-network-tool-call",
        slice: "MA02",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "RESUME_STREAM_UNTIL_IDLE_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/resume-stream-until-idle",
        slice: "MA02",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "STREAM_NETWORK_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/network",
        slice: "MA02",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "STREAM_VNEXT_DEPRECATED_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/streamVNext",
        slice: "MA02",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "STREAM_UI_MESSAGE_VNEXT_DEPRECATED_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/stream/vnext/ui",
        slice: "MA02",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "STREAM_UI_MESSAGE_DEPRECATED_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/stream/ui",
        slice: "MA02",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GENERATE_LEGACY_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/generate-legacy",
        slice: "MA02",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "STREAM_GENERATE_LEGACY_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/stream-legacy",
        slice: "MA02",
        state: crate::units::parity::State::Typed501,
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
    async fn every_ma02_operation_reaches_its_typed_slice() -> Result<(), Box<dyn std::error::Error>>
    {
        assert_eq!(OPERATIONS.len(), 23);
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
