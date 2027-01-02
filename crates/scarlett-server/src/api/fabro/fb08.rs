use axum::Router;
use sqlx::PgPool;
use std::sync::Arc;

use crate::units::parity::{Operation, State};
use crate::units::{fabro_sandboxes, fabro_sandboxes_production};

pub(crate) fn production_router<S>(pool: PgPool) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    let ports = fabro_sandboxes_production::DatabasePorts::new(pool);
    let state = Arc::new(fabro_sandboxes::SandboxPorts {
        runs: Arc::new(ports.clone()),
        providers: Arc::new(ports.clone()),
        inventory: Arc::new(ports),
    });
    Router::new().nest("/api/v1", fabro_sandboxes::routes(state))
}

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "generatePreviewUrl",
        method: "POST",
        path: "/api/v1/runs/{id}/preview",
        slice: "FB08",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "createRunSshAccess",
        method: "POST",
        path: "/api/v1/runs/{id}/ssh",
        slice: "FB08",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "listSandboxes",
        method: "GET",
        path: "/api/v1/sandboxes",
        slice: "FB08",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "retrieveSandbox",
        method: "GET",
        path: "/api/v1/sandboxes/{id}",
        slice: "FB08",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "retrieveRunSandbox",
        method: "GET",
        path: "/api/v1/runs/{id}/sandbox",
        slice: "FB08",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "listSandboxServices",
        method: "GET",
        path: "/api/v1/runs/{id}/sandbox/services",
        slice: "FB08",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "createSandboxVncPreview",
        method: "POST",
        path: "/api/v1/runs/{id}/sandbox/vnc",
        slice: "FB08",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "listSandboxFiles",
        method: "GET",
        path: "/api/v1/runs/{id}/sandbox/files",
        slice: "FB08",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "getSandboxFile",
        method: "GET",
        path: "/api/v1/runs/{id}/sandbox/file",
        slice: "FB08",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "putSandboxFile",
        method: "PUT",
        path: "/api/v1/runs/{id}/sandbox/file",
        slice: "FB08",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
];

#[cfg(test)]
mod tests {
    use super::OPERATIONS;
    use crate::units::parity::State;

    #[test]
    fn every_fb08_operation_is_an_existing_surface() {
        assert_eq!(OPERATIONS.len(), 10);
        assert!(
            OPERATIONS
                .iter()
                .all(|operation| operation.state == State::ExistingSurface)
        );
    }
}
