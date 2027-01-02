#[cfg(test)]
use axum::Router;

use crate::units::contract::Operation;
#[cfg(test)]
use crate::units::contract::typed501_router_for;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "CREATE_RESPONSE_ROUTE",
        method: "POST",
        path: "/api/v1/responses",
        slice: "MA20",
        state: crate::units::contract::State::ExplicitDispatch,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_RESPONSE_ROUTE",
        method: "GET",
        path: "/api/v1/responses/:responseId",
        slice: "MA20",
        state: crate::units::contract::State::ExplicitDispatch,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "DELETE_RESPONSE_ROUTE",
        method: "DELETE",
        path: "/api/v1/responses/:responseId",
        slice: "MA20",
        state: crate::units::contract::State::ExplicitDispatch,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "CREATE_CONVERSATION_ROUTE",
        method: "POST",
        path: "/api/v1/conversations",
        slice: "MA20",
        state: crate::units::contract::State::ExplicitDispatch,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_CONVERSATION_ROUTE",
        method: "GET",
        path: "/api/v1/conversations/:conversationId",
        slice: "MA20",
        state: crate::units::contract::State::ExplicitDispatch,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_CONVERSATION_ITEMS_ROUTE",
        method: "GET",
        path: "/api/v1/conversations/:conversationId/items",
        slice: "MA20",
        state: crate::units::contract::State::ExplicitDispatch,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "DELETE_CONVERSATION_ROUTE",
        method: "DELETE",
        path: "/api/v1/conversations/:conversationId",
        slice: "MA20",
        state: crate::units::contract::State::ExplicitDispatch,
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
    async fn explicit_contract_operations_are_not_synthesized_by_the_slice_router()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(OPERATIONS.len(), 7);
        let app = router();
        assert!(OPERATIONS.iter().all(|operation| {
            operation.state == crate::units::contract::State::ExplicitDispatch
        }));
        for operation in OPERATIONS
            .iter()
            .filter(|operation| operation.state != crate::units::contract::State::Typed501)
        {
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
