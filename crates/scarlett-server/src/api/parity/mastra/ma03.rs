#[cfg(test)]
use axum::Router;

use crate::units::parity::Operation;
#[cfg(test)]
use crate::units::parity::typed501_router_for;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "SEND_AGENT_MESSAGE_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/send-message",
        slice: "MA03",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "QUEUE_AGENT_MESSAGE_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/queue-message",
        slice: "MA03",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "QUEUE_AGENT_SIGNAL_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/queue-signal",
        slice: "MA03",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "SEND_AGENT_SIGNAL_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/signals",
        slice: "MA03",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "ABORT_AGENT_RUN_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/runs/:runId/abort",
        slice: "MA03",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "ABORT_AGENT_THREAD_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/threads/abort",
        slice: "MA03",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_AGENT_THREAD_OBJECTIVE_ROUTE",
        method: "GET",
        path: "/api/agents/:agentId/threads/:threadId/objective",
        slice: "MA03",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "SET_AGENT_THREAD_OBJECTIVE_ROUTE",
        method: "PUT",
        path: "/api/agents/:agentId/threads/:threadId/objective",
        slice: "MA03",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "UPDATE_AGENT_THREAD_OBJECTIVE_ROUTE",
        method: "PATCH",
        path: "/api/agents/:agentId/threads/:threadId/objective",
        slice: "MA03",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "CLEAR_AGENT_THREAD_OBJECTIVE_ROUTE",
        method: "DELETE",
        path: "/api/agents/:agentId/threads/:threadId/objective",
        slice: "MA03",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "CANCEL_AGENT_PENDING_SIGNALS_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/threads/signals/cancel",
        slice: "MA03",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "SUBSCRIBE_AGENT_THREAD_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/threads/subscribe",
        slice: "MA03",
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
    use crate::units::parity::{State, sample_path};

    #[test]
    fn only_subscribe_remains_typed() {
        assert_eq!(OPERATIONS.len(), 12);
        for operation in OPERATIONS {
            let expected = if operation.operation == "SUBSCRIBE_AGENT_THREAD_ROUTE" {
                State::Typed501
            } else {
                State::Legacy
            };
            assert_eq!(operation.state, expected, "{}", operation.operation);
        }
    }

    #[tokio::test]
    async fn typed_operations_return_not_implemented() -> Result<(), Box<dyn std::error::Error>> {
        let app = router();
        for operation in OPERATIONS
            .iter()
            .filter(|operation| operation.state == State::Typed501)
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
