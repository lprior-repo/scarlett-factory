#[cfg(test)]
use axum::Router;

use crate::units::parity::Operation;
#[cfg(test)]
use crate::units::parity::typed501_router_for;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "LIST_TOOLS_ROUTE",
        method: "GET",
        path: "/api/tools",
        slice: "MA16",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_TOOL_BY_ID_ROUTE",
        method: "GET",
        path: "/api/tools/:toolId",
        slice: "MA16",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "EXECUTE_TOOL_ROUTE",
        method: "POST",
        path: "/api/tools/:toolId/execute",
        slice: "MA16",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "LIST_PROCESSORS_ROUTE",
        method: "GET",
        path: "/api/processors",
        slice: "MA16",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_PROCESSOR_BY_ID_ROUTE",
        method: "GET",
        path: "/api/processors/:processorId",
        slice: "MA16",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "EXECUTE_PROCESSOR_ROUTE",
        method: "POST",
        path: "/api/processors/:processorId/execute",
        slice: "MA16",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "LIST_TOOL_PROVIDERS_ROUTE",
        method: "GET",
        path: "/api/tool-providers",
        slice: "MA16",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "LIST_TOOL_PROVIDER_TOOLKITS_ROUTE",
        method: "GET",
        path: "/api/tool-providers/:providerId/toolkits",
        slice: "MA16",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "LIST_TOOL_PROVIDER_TOOLS_ROUTE",
        method: "GET",
        path: "/api/tool-providers/:providerId/tools",
        slice: "MA16",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_TOOL_PROVIDER_TOOL_SCHEMA_ROUTE",
        method: "GET",
        path: "/api/tool-providers/:providerId/tools/:toolSlug/schema",
        slice: "MA16",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "AUTHORIZE_TOOL_PROVIDER_ROUTE",
        method: "POST",
        path: "/api/tool-providers/:providerId/authorize",
        slice: "MA16",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_TOOL_PROVIDER_AUTH_STATUS_ROUTE",
        method: "GET",
        path: "/api/tool-providers/:providerId/auth-status/:authId",
        slice: "MA16",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "TOOL_PROVIDER_CONNECTION_STATUS_ROUTE",
        method: "POST",
        path: "/api/tool-providers/:providerId/connection-status",
        slice: "MA16",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "LIST_TOOL_PROVIDER_CONNECTIONS_ROUTE",
        method: "GET",
        path: "/api/tool-providers/:providerId/connections",
        slice: "MA16",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "LIST_TOOL_PROVIDER_CONNECTION_FIELDS_ROUTE",
        method: "GET",
        path: "/api/tool-providers/:providerId/connection-fields",
        slice: "MA16",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "DISCONNECT_TOOL_PROVIDER_CONNECTION_ROUTE",
        method: "DELETE",
        path: "/api/tool-providers/:providerId/connections/:connectionId",
        slice: "MA16",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "UPDATE_TOOL_PROVIDER_CONNECTION_ROUTE",
        method: "PATCH",
        path: "/api/tool-providers/:providerId/connections/:connectionId",
        slice: "MA16",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_TOOL_PROVIDER_CONNECTION_USAGE_ROUTE",
        method: "GET",
        path: "/api/tool-providers/:providerId/connections/:connectionId/usage",
        slice: "MA16",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_TOOL_PROVIDER_HEALTH_ROUTE",
        method: "GET",
        path: "/api/tool-providers/:providerId/health",
        slice: "MA16",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "LIST_PROCESSOR_PROVIDERS_ROUTE",
        method: "GET",
        path: "/api/processor-providers",
        slice: "MA16",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_PROCESSOR_PROVIDER_ROUTE",
        method: "GET",
        path: "/api/processor-providers/:providerId",
        slice: "MA16",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "SUBMIT_VAULT_REQUEST_ROUTE",
        method: "POST",
        path: "/api/vault/requests/submit",
        slice: "MA16",
        state: crate::units::parity::State::ExistingSurface,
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
    async fn every_ma16_operation_reaches_its_typed_slice() -> Result<(), Box<dyn std::error::Error>>
    {
        assert_eq!(OPERATIONS.len(), 22);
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
