use axum::Router;

use crate::units::parity::{Operation, router_for};

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "CREATE_RESPONSE_ROUTE",
        method: "POST",
        path: "/api/v1/responses",
        slice: "MA20",
        state: crate::units::parity::State::ExplicitDispatch,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_RESPONSE_ROUTE",
        method: "GET",
        path: "/api/v1/responses/:responseId",
        slice: "MA20",
        state: crate::units::parity::State::ExplicitDispatch,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "DELETE_RESPONSE_ROUTE",
        method: "DELETE",
        path: "/api/v1/responses/:responseId",
        slice: "MA20",
        state: crate::units::parity::State::ExplicitDispatch,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "CREATE_CONVERSATION_ROUTE",
        method: "POST",
        path: "/api/v1/conversations",
        slice: "MA20",
        state: crate::units::parity::State::ExplicitDispatch,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_CONVERSATION_ROUTE",
        method: "GET",
        path: "/api/v1/conversations/:conversationId",
        slice: "MA20",
        state: crate::units::parity::State::ExplicitDispatch,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_CONVERSATION_ITEMS_ROUTE",
        method: "GET",
        path: "/api/v1/conversations/:conversationId/items",
        slice: "MA20",
        state: crate::units::parity::State::ExplicitDispatch,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "DELETE_CONVERSATION_ROUTE",
        method: "DELETE",
        path: "/api/v1/conversations/:conversationId",
        slice: "MA20",
        state: crate::units::parity::State::ExplicitDispatch,
        public: false,
        body_limit: 4718592,
    },
];

pub(crate) fn router() -> Router {
    router_for(OPERATIONS)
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
    async fn every_ma20_operation_reaches_its_typed_slice() -> Result<(), Box<dyn std::error::Error>>
    {
        assert_eq!(OPERATIONS.len(), 7);
        let app = router();
        for operation in OPERATIONS {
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
