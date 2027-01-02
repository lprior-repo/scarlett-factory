#[cfg(test)]
use axum::Router;

use crate::units::parity::Operation;
#[cfg(test)]
use crate::units::parity::typed501_router_for;

#[path = "agent_card.rs"]
mod agent_card;

pub(crate) use agent_card::routes;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "AGENT_EXECUTION_ROUTE",
        method: "POST",
        path: "/api/a2a/:agentId",
        slice: "MA21",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "LIST_CHANNEL_PLATFORMS_ROUTE",
        method: "GET",
        path: "/api/channels/platforms",
        slice: "MA21",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "LIST_CHANNEL_INSTALLATIONS_ROUTE",
        method: "GET",
        path: "/api/channels/:platform/installations",
        slice: "MA21",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "CONNECT_CHANNEL_ROUTE",
        method: "POST",
        path: "/api/channels/:platform/connect",
        slice: "MA21",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "RECONCILE_CHANNEL_ROUTE",
        method: "POST",
        path: "/api/channels/:platform/:agentId/reconcile",
        slice: "MA21",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "DISCONNECT_CHANNEL_ROUTE",
        method: "POST",
        path: "/api/channels/:platform/:agentId/disconnect",
        slice: "MA21",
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
    async fn deferred_ma21_operations_name_their_dependencies()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(OPERATIONS.len(), 6);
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
            assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
            let body = axum::body::to_bytes(response.into_body(), 4096).await?;
            let body: serde_json::Value = serde_json::from_slice(&body)?;
            let expected = if operation.operation == "AGENT_EXECUTION_ROUTE" {
                "F3 api_runs; F4 follow"
            } else {
                "channel provider registry"
            };
            assert_eq!(body["dependency"], expected);
            assert_eq!(body["slice"], "MA21");
        }
        Ok(())
    }
}
