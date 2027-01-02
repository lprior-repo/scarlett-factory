#[cfg(test)]
use axum::Router;

use crate::units::contract::Operation;
#[cfg(test)]
use crate::units::contract::typed501_router_for;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_WORKSPACES_ROUTE",
        method: "GET",
        path: "/api/workspaces",
        slice: "MA12",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_WORKSPACE_ROUTE",
        method: "GET",
        path: "/api/workspaces/:workspaceId",
        slice: "MA12",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "WORKSPACE_FS_READ_ROUTE",
        method: "GET",
        path: "/api/workspaces/:workspaceId/fs/read",
        slice: "MA12",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "WORKSPACE_FS_WRITE_ROUTE",
        method: "POST",
        path: "/api/workspaces/:workspaceId/fs/write",
        slice: "MA12",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "WORKSPACE_FS_LIST_ROUTE",
        method: "GET",
        path: "/api/workspaces/:workspaceId/fs/list",
        slice: "MA12",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "WORKSPACE_FS_DELETE_ROUTE",
        method: "DELETE",
        path: "/api/workspaces/:workspaceId/fs/delete",
        slice: "MA12",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "WORKSPACE_FS_MKDIR_ROUTE",
        method: "POST",
        path: "/api/workspaces/:workspaceId/fs/mkdir",
        slice: "MA12",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "WORKSPACE_FS_STAT_ROUTE",
        method: "GET",
        path: "/api/workspaces/:workspaceId/fs/stat",
        slice: "MA12",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "WORKSPACE_SEARCH_ROUTE",
        method: "GET",
        path: "/api/workspaces/:workspaceId/search",
        slice: "MA12",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "WORKSPACE_INDEX_ROUTE",
        method: "POST",
        path: "/api/workspaces/:workspaceId/index",
        slice: "MA12",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "WORKSPACE_SEARCH_SKILLS_ROUTE",
        method: "GET",
        path: "/api/workspaces/:workspaceId/skills/search",
        slice: "MA12",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "WORKSPACE_LIST_SKILLS_ROUTE",
        method: "GET",
        path: "/api/workspaces/:workspaceId/skills",
        slice: "MA12",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "WORKSPACE_GET_SKILL_ROUTE",
        method: "GET",
        path: "/api/workspaces/:workspaceId/skills/:skillName",
        slice: "MA12",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "WORKSPACE_LIST_SKILL_REFERENCES_ROUTE",
        method: "GET",
        path: "/api/workspaces/:workspaceId/skills/:skillName/references",
        slice: "MA12",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "WORKSPACE_GET_SKILL_REFERENCE_ROUTE",
        method: "GET",
        path: "/api/workspaces/:workspaceId/skills/:skillName/references/:referencePath",
        slice: "MA12",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "WORKSPACE_SKILLS_SH_SEARCH_ROUTE",
        method: "GET",
        path: "/api/workspaces/:workspaceId/skills-sh/search",
        slice: "MA12",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "WORKSPACE_SKILLS_SH_POPULAR_ROUTE",
        method: "GET",
        path: "/api/workspaces/:workspaceId/skills-sh/popular",
        slice: "MA12",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "WORKSPACE_SKILLS_SH_PREVIEW_ROUTE",
        method: "GET",
        path: "/api/workspaces/:workspaceId/skills-sh/preview",
        slice: "MA12",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "WORKSPACE_SKILLS_SH_INSTALL_ROUTE",
        method: "POST",
        path: "/api/workspaces/:workspaceId/skills-sh/install",
        slice: "MA12",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "WORKSPACE_SKILLS_SH_REMOVE_ROUTE",
        method: "POST",
        path: "/api/workspaces/:workspaceId/skills-sh/remove",
        slice: "MA12",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "WORKSPACE_SKILLS_SH_UPDATE_ROUTE",
        method: "POST",
        path: "/api/workspaces/:workspaceId/skills-sh/update",
        slice: "MA12",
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
