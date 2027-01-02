#[cfg(test)]
use axum::Router;

use crate::units::contract::Operation;
#[cfg(test)]
use crate::units::contract::typed501_router_for;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_STORED_AGENTS_ROUTE",
        method: "GET",
        path: "/api/stored/agents",
        slice: "MA14",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "PREVIEW_INSTRUCTIONS_ROUTE",
        method: "POST",
        path: "/api/stored/agents/preview-instructions",
        slice: "MA14",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_STORED_AGENT_DEPENDENTS_ROUTE",
        method: "GET",
        path: "/api/stored/agents/:storedAgentId/dependents",
        slice: "MA14",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "EXPORT_STORED_AGENT_ROUTE",
        method: "POST",
        path: "/api/stored/agents/:storedAgentId/export",
        slice: "MA14",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "OPEN_STORED_AGENT_CHANGE_REQUEST_ROUTE",
        method: "POST",
        path: "/api/stored/agents/:storedAgentId/change-request",
        slice: "MA14",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_STORED_AGENT_ROUTE",
        method: "GET",
        path: "/api/stored/agents/:storedAgentId",
        slice: "MA14",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "CREATE_STORED_AGENT_ROUTE",
        method: "POST",
        path: "/api/stored/agents",
        slice: "MA14",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "UPDATE_STORED_AGENT_ROUTE",
        method: "PATCH",
        path: "/api/stored/agents/:storedAgentId",
        slice: "MA14",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "DELETE_STORED_AGENT_ROUTE",
        method: "DELETE",
        path: "/api/stored/agents/:storedAgentId",
        slice: "MA14",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_AGENT_VERSIONS_ROUTE",
        method: "GET",
        path: "/api/stored/agents/:agentId/versions",
        slice: "MA14",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "CREATE_AGENT_VERSION_ROUTE",
        method: "POST",
        path: "/api/stored/agents/:agentId/versions",
        slice: "MA14",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "COMPARE_AGENT_VERSIONS_ROUTE",
        method: "GET",
        path: "/api/stored/agents/:agentId/versions/compare",
        slice: "MA14",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_AGENT_VERSION_ROUTE",
        method: "GET",
        path: "/api/stored/agents/:agentId/versions/:versionId",
        slice: "MA14",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "ACTIVATE_AGENT_VERSION_ROUTE",
        method: "POST",
        path: "/api/stored/agents/:agentId/versions/:versionId/activate",
        slice: "MA14",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "RESTORE_AGENT_VERSION_ROUTE",
        method: "POST",
        path: "/api/stored/agents/:agentId/versions/:versionId/restore",
        slice: "MA14",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "DELETE_AGENT_VERSION_ROUTE",
        method: "DELETE",
        path: "/api/stored/agents/:agentId/versions/:versionId",
        slice: "MA14",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "FAVORITE_STORED_AGENT_ROUTE",
        method: "PUT",
        path: "/api/stored/agents/:storedAgentId/favorite",
        slice: "MA14",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "UNFAVORITE_STORED_AGENT_ROUTE",
        method: "DELETE",
        path: "/api/stored/agents/:storedAgentId/favorite",
        slice: "MA14",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_STORED_WORKSPACES_ROUTE",
        method: "GET",
        path: "/api/stored/workspaces",
        slice: "MA14",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_STORED_WORKSPACE_ROUTE",
        method: "GET",
        path: "/api/stored/workspaces/:storedWorkspaceId",
        slice: "MA14",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "CREATE_STORED_WORKSPACE_ROUTE",
        method: "POST",
        path: "/api/stored/workspaces",
        slice: "MA14",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "UPDATE_STORED_WORKSPACE_ROUTE",
        method: "PATCH",
        path: "/api/stored/workspaces/:storedWorkspaceId",
        slice: "MA14",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "DELETE_STORED_WORKSPACE_ROUTE",
        method: "DELETE",
        path: "/api/stored/workspaces/:storedWorkspaceId",
        slice: "MA14",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_STORED_SKILLS_ROUTE",
        method: "GET",
        path: "/api/stored/skills",
        slice: "MA14",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_STORED_SKILL_ROUTE",
        method: "GET",
        path: "/api/stored/skills/:storedSkillId",
        slice: "MA14",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "CREATE_STORED_SKILL_ROUTE",
        method: "POST",
        path: "/api/stored/skills",
        slice: "MA14",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "UPDATE_STORED_SKILL_ROUTE",
        method: "PATCH",
        path: "/api/stored/skills/:storedSkillId",
        slice: "MA14",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "DELETE_STORED_SKILL_ROUTE",
        method: "DELETE",
        path: "/api/stored/skills/:storedSkillId",
        slice: "MA14",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "PUBLISH_STORED_SKILL_ROUTE",
        method: "POST",
        path: "/api/stored/skills/:storedSkillId/publish",
        slice: "MA14",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "FAVORITE_STORED_SKILL_ROUTE",
        method: "PUT",
        path: "/api/stored/skills/:storedSkillId/favorite",
        slice: "MA14",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "UNFAVORITE_STORED_SKILL_ROUTE",
        method: "DELETE",
        path: "/api/stored/skills/:storedSkillId/favorite",
        slice: "MA14",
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
        assert_eq!(OPERATIONS.len(), 31);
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
