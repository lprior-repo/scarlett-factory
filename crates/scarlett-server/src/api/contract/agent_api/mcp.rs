#[cfg(test)]
use axum::Router;

use crate::units::contract::Operation;
#[cfg(test)]
use crate::units::contract::typed501_router_for;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "BUILTIN_MCP_SERVER_CARD_ROUTE",
        method: "ALL",
        path: "/api/mcp/server-card",
        slice: "MA13",
        state: crate::units::contract::State::Legacy,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "BUILTIN_MCP_HTTP_ROUTE",
        method: "ALL",
        path: "/api/mcp",
        slice: "MA13",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "BUILTIN_MCP_DESCRIPTOR_ROUTE",
        method: "GET",
        path: "/api/mcp/builtin",
        slice: "MA13",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_MCP_SERVERS_ROUTE",
        method: "GET",
        path: "/api/mcp/v0/servers",
        slice: "MA13",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_MCP_SERVER_DETAIL_ROUTE",
        method: "GET",
        path: "/api/mcp/v0/servers/:id",
        slice: "MA13",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_MCP_SERVER_TOOLS_ROUTE",
        method: "GET",
        path: "/api/mcp/:serverId/tools",
        slice: "MA13",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_MCP_SERVER_TOOL_DETAIL_ROUTE",
        method: "GET",
        path: "/api/mcp/:serverId/tools/:toolId",
        slice: "MA13",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "EXECUTE_MCP_SERVER_TOOL_ROUTE",
        method: "POST",
        path: "/api/mcp/:serverId/tools/:toolId/execute",
        slice: "MA13",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_MCP_SERVER_RESOURCES_ROUTE",
        method: "GET",
        path: "/api/mcp/:serverId/resources",
        slice: "MA13",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "READ_MCP_SERVER_RESOURCE_ROUTE",
        method: "POST",
        path: "/api/mcp/:serverId/resources/read",
        slice: "MA13",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_MCP_SERVER_EVENTS_ROUTE",
        method: "GET",
        path: "/api/mcp/:serverId/events",
        slice: "MA13",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "POLL_MCP_SERVER_EVENT_ROUTE",
        method: "POST",
        path: "/api/mcp/:serverId/events/:eventName/poll",
        slice: "MA13",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "STREAM_MCP_SERVER_EVENT_ROUTE",
        method: "POST",
        path: "/api/mcp/:serverId/events/:eventName/stream",
        slice: "MA13",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "EMIT_MCP_SERVER_EVENT_ROUTE",
        method: "POST",
        path: "/api/mcp/:serverId/events/:eventName/emit",
        slice: "MA13",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_MCP_SERVER_TASKS_ROUTE",
        method: "GET",
        path: "/api/mcp/:serverId/tasks",
        slice: "MA13",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "FIND_MCP_SERVER_TASK_ROUTE",
        method: "POST",
        path: "/api/mcp/:serverId/tasks/find",
        slice: "MA13",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "CANCEL_MCP_SERVER_TASK_ROUTE",
        method: "POST",
        path: "/api/mcp/:serverId/tasks/:taskKey/cancel",
        slice: "MA13",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "ANSWER_MCP_SERVER_TASK_ROUTE",
        method: "POST",
        path: "/api/mcp/:serverId/tasks/:taskKey/input",
        slice: "MA13",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "MCP_HTTP_TRANSPORT_ROUTE",
        method: "ALL",
        path: "/api/mcp/:serverId/mcp",
        slice: "MA13",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "MCP_SSE_TRANSPORT_ROUTE",
        method: "ALL",
        path: "/api/mcp/:serverId/sse",
        slice: "MA13",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "MCP_SSE_MESSAGES_ROUTE",
        method: "POST",
        path: "/api/mcp/:serverId/messages",
        slice: "MA13",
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
        assert_eq!(OPERATIONS.len(), 21);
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
