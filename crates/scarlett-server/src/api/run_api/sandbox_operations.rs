use axum::Router;
use sqlx::PgPool;
use std::sync::Arc;

use crate::units::contract::{Operation, State};
use crate::units::{run_api_sandboxes, run_api_sandboxes_production};

pub(crate) fn production_router<S>(pool: PgPool) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    let ports = run_api_sandboxes_production::DatabasePorts::new(pool);
    let state = Arc::new(run_api_sandboxes::SandboxPorts {
        runs: Arc::new(ports.clone()),
        providers: Arc::new(ports.clone()),
        inventory: Arc::new(ports),
    });
    Router::new().nest("/api/v1", run_api_sandboxes::routes(state))
}

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "generatePreviewUrl",
        method: "POST",
        path: "/api/v1/runs/{id}/preview",
        slice: "FB08",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "createRunSshAccess",
        method: "POST",
        path: "/api/v1/runs/{id}/ssh",
        slice: "FB08",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "listSandboxes",
        method: "GET",
        path: "/api/v1/sandboxes",
        slice: "FB08",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "retrieveSandbox",
        method: "GET",
        path: "/api/v1/sandboxes/{id}",
        slice: "FB08",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "retrieveRunSandbox",
        method: "GET",
        path: "/api/v1/runs/{id}/sandbox",
        slice: "FB08",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "listSandboxServices",
        method: "GET",
        path: "/api/v1/runs/{id}/sandbox/services",
        slice: "FB08",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "createSandboxVncPreview",
        method: "POST",
        path: "/api/v1/runs/{id}/sandbox/vnc",
        slice: "FB08",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "listSandboxFiles",
        method: "GET",
        path: "/api/v1/runs/{id}/sandbox/files",
        slice: "FB08",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "getSandboxFile",
        method: "GET",
        path: "/api/v1/runs/{id}/sandbox/file",
        slice: "FB08",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "putSandboxFile",
        method: "PUT",
        path: "/api/v1/runs/{id}/sandbox/file",
        slice: "FB08",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
];

#[cfg(test)]
mod tests {
    use super::OPERATIONS;
    use crate::units::contract::State;

    #[test]
    fn every_sandboxes_operation_is_an_existing_surface() {
        assert_eq!(OPERATIONS.len(), 10);
        assert!(
            OPERATIONS
                .iter()
                .all(|operation| operation.state == State::ExistingSurface)
        );
    }
}
