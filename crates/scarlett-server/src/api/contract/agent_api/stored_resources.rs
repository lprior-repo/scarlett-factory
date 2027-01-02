#[cfg(test)]
use axum::Router;

use crate::units::contract::Operation;
#[cfg(test)]
use crate::units::contract::typed501_router_for;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_STORED_MCP_CLIENTS_ROUTE",
        method: "GET",
        path: "/api/stored/mcp-clients",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_STORED_MCP_CLIENT_ROUTE",
        method: "GET",
        path: "/api/stored/mcp-clients/:storedMCPClientId",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "CREATE_STORED_MCP_CLIENT_ROUTE",
        method: "POST",
        path: "/api/stored/mcp-clients",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "UPDATE_STORED_MCP_CLIENT_ROUTE",
        method: "PATCH",
        path: "/api/stored/mcp-clients/:storedMCPClientId",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "DELETE_STORED_MCP_CLIENT_ROUTE",
        method: "DELETE",
        path: "/api/stored/mcp-clients/:storedMCPClientId",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_MCP_CLIENT_VERSIONS_ROUTE",
        method: "GET",
        path: "/api/stored/mcp-clients/:mcpClientId/versions",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "CREATE_MCP_CLIENT_VERSION_ROUTE",
        method: "POST",
        path: "/api/stored/mcp-clients/:mcpClientId/versions",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "COMPARE_MCP_CLIENT_VERSIONS_ROUTE",
        method: "GET",
        path: "/api/stored/mcp-clients/:mcpClientId/versions/compare",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_MCP_CLIENT_VERSION_ROUTE",
        method: "GET",
        path: "/api/stored/mcp-clients/:mcpClientId/versions/:versionId",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "ACTIVATE_MCP_CLIENT_VERSION_ROUTE",
        method: "POST",
        path: "/api/stored/mcp-clients/:mcpClientId/versions/:versionId/activate",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "RESTORE_MCP_CLIENT_VERSION_ROUTE",
        method: "POST",
        path: "/api/stored/mcp-clients/:mcpClientId/versions/:versionId/restore",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "DELETE_MCP_CLIENT_VERSION_ROUTE",
        method: "DELETE",
        path: "/api/stored/mcp-clients/:mcpClientId/versions/:versionId",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_STORED_PROMPT_BLOCKS_ROUTE",
        method: "GET",
        path: "/api/stored/prompt-blocks",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_STORED_PROMPT_BLOCK_ROUTE",
        method: "GET",
        path: "/api/stored/prompt-blocks/:storedPromptBlockId",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "CREATE_STORED_PROMPT_BLOCK_ROUTE",
        method: "POST",
        path: "/api/stored/prompt-blocks",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "UPDATE_STORED_PROMPT_BLOCK_ROUTE",
        method: "PATCH",
        path: "/api/stored/prompt-blocks/:storedPromptBlockId",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "DELETE_STORED_PROMPT_BLOCK_ROUTE",
        method: "DELETE",
        path: "/api/stored/prompt-blocks/:storedPromptBlockId",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_PROMPT_BLOCK_VERSIONS_ROUTE",
        method: "GET",
        path: "/api/stored/prompt-blocks/:promptBlockId/versions",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "CREATE_PROMPT_BLOCK_VERSION_ROUTE",
        method: "POST",
        path: "/api/stored/prompt-blocks/:promptBlockId/versions",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "COMPARE_PROMPT_BLOCK_VERSIONS_ROUTE",
        method: "GET",
        path: "/api/stored/prompt-blocks/:promptBlockId/versions/compare",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_PROMPT_BLOCK_VERSION_ROUTE",
        method: "GET",
        path: "/api/stored/prompt-blocks/:promptBlockId/versions/:versionId",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "ACTIVATE_PROMPT_BLOCK_VERSION_ROUTE",
        method: "POST",
        path: "/api/stored/prompt-blocks/:promptBlockId/versions/:versionId/activate",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "RESTORE_PROMPT_BLOCK_VERSION_ROUTE",
        method: "POST",
        path: "/api/stored/prompt-blocks/:promptBlockId/versions/:versionId/restore",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "DELETE_PROMPT_BLOCK_VERSION_ROUTE",
        method: "DELETE",
        path: "/api/stored/prompt-blocks/:promptBlockId/versions/:versionId",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_STORED_SCORERS_ROUTE",
        method: "GET",
        path: "/api/stored/scorers",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_STORED_SCORER_ROUTE",
        method: "GET",
        path: "/api/stored/scorers/:storedScorerId",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "CREATE_STORED_SCORER_ROUTE",
        method: "POST",
        path: "/api/stored/scorers",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "UPDATE_STORED_SCORER_ROUTE",
        method: "PATCH",
        path: "/api/stored/scorers/:storedScorerId",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "DELETE_STORED_SCORER_ROUTE",
        method: "DELETE",
        path: "/api/stored/scorers/:storedScorerId",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_SCORER_VERSIONS_ROUTE",
        method: "GET",
        path: "/api/stored/scorers/:scorerId/versions",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "CREATE_SCORER_VERSION_ROUTE",
        method: "POST",
        path: "/api/stored/scorers/:scorerId/versions",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "COMPARE_SCORER_VERSIONS_ROUTE",
        method: "GET",
        path: "/api/stored/scorers/:scorerId/versions/compare",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_SCORER_VERSION_ROUTE",
        method: "GET",
        path: "/api/stored/scorers/:scorerId/versions/:versionId",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "ACTIVATE_SCORER_VERSION_ROUTE",
        method: "POST",
        path: "/api/stored/scorers/:scorerId/versions/:versionId/activate",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "RESTORE_SCORER_VERSION_ROUTE",
        method: "POST",
        path: "/api/stored/scorers/:scorerId/versions/:versionId/restore",
        slice: "MA15",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "DELETE_SCORER_VERSION_ROUTE",
        method: "DELETE",
        path: "/api/stored/scorers/:scorerId/versions/:versionId",
        slice: "MA15",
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
    async fn non_typed_contract_operations_are_left_to_their_existing_handlers()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(OPERATIONS.len(), 36);
        let app = router();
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
