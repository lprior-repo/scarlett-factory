#[cfg(test)]
use axum::Router;

use crate::units::contract::Operation;
#[cfg(test)]
use crate::units::contract::typed501_router_for;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "SEND_AGENT_MESSAGE_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/send-message",
        slice: "MA03",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "QUEUE_AGENT_MESSAGE_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/queue-message",
        slice: "MA03",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "QUEUE_AGENT_SIGNAL_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/queue-signal",
        slice: "MA03",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "SEND_AGENT_SIGNAL_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/signals",
        slice: "MA03",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "ABORT_AGENT_RUN_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/runs/:runId/abort",
        slice: "MA03",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "ABORT_AGENT_THREAD_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/threads/abort",
        slice: "MA03",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_AGENT_THREAD_OBJECTIVE_ROUTE",
        method: "GET",
        path: "/api/agents/:agentId/threads/:threadId/objective",
        slice: "MA03",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "SET_AGENT_THREAD_OBJECTIVE_ROUTE",
        method: "PUT",
        path: "/api/agents/:agentId/threads/:threadId/objective",
        slice: "MA03",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "UPDATE_AGENT_THREAD_OBJECTIVE_ROUTE",
        method: "PATCH",
        path: "/api/agents/:agentId/threads/:threadId/objective",
        slice: "MA03",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "CLEAR_AGENT_THREAD_OBJECTIVE_ROUTE",
        method: "DELETE",
        path: "/api/agents/:agentId/threads/:threadId/objective",
        slice: "MA03",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "CANCEL_AGENT_PENDING_SIGNALS_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/threads/signals/cancel",
        slice: "MA03",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "SUBSCRIBE_AGENT_THREAD_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/threads/subscribe",
        slice: "MA03",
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
    async fn implemented_operations_remain_on_their_existing_handlers()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(OPERATIONS.len(), 12);
        let app = router();
        for operation in OPERATIONS {
            let request = Request::builder()
                .extension(crate::connection_metadata::loopback())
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
