#[cfg(test)]
use axum::Router;

use crate::units::parity::Operation;
#[cfg(test)]
use crate::units::parity::typed501_router_for;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_MEMORY_STATUS_ROUTE",
        method: "GET",
        path: "/api/memory/status",
        slice: "MA07",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_MEMORY_CONFIG_ROUTE",
        method: "GET",
        path: "/api/memory/config",
        slice: "MA07",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_OBSERVATIONAL_MEMORY_ROUTE",
        method: "GET",
        path: "/api/memory/observational-memory",
        slice: "MA07",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "AWAIT_BUFFER_STATUS_ROUTE",
        method: "POST",
        path: "/api/memory/observational-memory/buffer-status",
        slice: "MA07",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "LIST_THREADS_ROUTE",
        method: "GET",
        path: "/api/memory/threads",
        slice: "MA07",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_THREAD_BY_ID_ROUTE",
        method: "GET",
        path: "/api/memory/threads/:threadId",
        slice: "MA07",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "LIST_MESSAGES_ROUTE",
        method: "GET",
        path: "/api/memory/threads/:threadId/messages",
        slice: "MA07",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_WORKING_MEMORY_ROUTE",
        method: "GET",
        path: "/api/memory/threads/:threadId/working-memory",
        slice: "MA07",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_RESOURCE_WORKING_MEMORY_ROUTE",
        method: "GET",
        path: "/api/memory/working-memory",
        slice: "MA07",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "SAVE_MESSAGES_ROUTE",
        method: "POST",
        path: "/api/memory/save-messages",
        slice: "MA07",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "CREATE_THREAD_ROUTE",
        method: "POST",
        path: "/api/memory/threads",
        slice: "MA07",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "UPDATE_THREAD_ROUTE",
        method: "PATCH",
        path: "/api/memory/threads/:threadId",
        slice: "MA07",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "DELETE_THREAD_ROUTE",
        method: "DELETE",
        path: "/api/memory/threads/:threadId",
        slice: "MA07",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "CLONE_THREAD_ROUTE",
        method: "POST",
        path: "/api/memory/threads/:threadId/clone",
        slice: "MA07",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "BRANCH_THREAD_ROUTE",
        method: "POST",
        path: "/api/memory/threads/:threadId/branch",
        slice: "MA07",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_PARENT_THREAD_ROUTE",
        method: "GET",
        path: "/api/memory/threads/:threadId/parent",
        slice: "MA07",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "LIST_THREAD_BRANCHES_ROUTE",
        method: "GET",
        path: "/api/memory/threads/:threadId/branches",
        slice: "MA07",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_BRANCH_HISTORY_ROUTE",
        method: "GET",
        path: "/api/memory/threads/:threadId/branch-history",
        slice: "MA07",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "TRANSFER_THREAD_ROUTE",
        method: "POST",
        path: "/api/memory/threads/:threadId/transfer",
        slice: "MA07",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "UPDATE_WORKING_MEMORY_ROUTE",
        method: "POST",
        path: "/api/memory/threads/:threadId/working-memory",
        slice: "MA07",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "DELETE_MESSAGES_ROUTE",
        method: "POST",
        path: "/api/memory/messages/delete",
        slice: "MA07",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "SEARCH_MEMORY_ROUTE",
        method: "GET",
        path: "/api/memory/search",
        slice: "MA07",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_MEMORY_STATUS_NETWORK_ROUTE",
        method: "GET",
        path: "/api/memory/network/status",
        slice: "MA07",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "LIST_THREADS_NETWORK_ROUTE",
        method: "GET",
        path: "/api/memory/network/threads",
        slice: "MA07",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_THREAD_BY_ID_NETWORK_ROUTE",
        method: "GET",
        path: "/api/memory/network/threads/:threadId",
        slice: "MA07",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "LIST_MESSAGES_NETWORK_ROUTE",
        method: "GET",
        path: "/api/memory/network/threads/:threadId/messages",
        slice: "MA07",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "SAVE_MESSAGES_NETWORK_ROUTE",
        method: "POST",
        path: "/api/memory/network/save-messages",
        slice: "MA07",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "CREATE_THREAD_NETWORK_ROUTE",
        method: "POST",
        path: "/api/memory/network/threads",
        slice: "MA07",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "UPDATE_THREAD_NETWORK_ROUTE",
        method: "PATCH",
        path: "/api/memory/network/threads/:threadId",
        slice: "MA07",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "DELETE_THREAD_NETWORK_ROUTE",
        method: "DELETE",
        path: "/api/memory/network/threads/:threadId",
        slice: "MA07",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "DELETE_MESSAGES_NETWORK_ROUTE",
        method: "POST",
        path: "/api/memory/network/messages/delete",
        slice: "MA07",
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
    async fn every_ma07_operation_reaches_its_typed_slice() -> Result<(), Box<dyn std::error::Error>>
    {
        assert_eq!(OPERATIONS.len(), 31);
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
