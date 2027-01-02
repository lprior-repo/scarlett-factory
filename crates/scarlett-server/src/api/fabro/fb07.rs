use axum::Router;
use sqlx::PgPool;

use super::artifacts;
use crate::units::parity::Operation;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "writeRunArtifactContent",
        method: "PUT",
        path: "/api/v1/runs/{id}/artifacts/content/{digest}",
        slice: "FB07",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 10485760,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "writeRunBlob",
        method: "POST",
        path: "/api/v1/runs/{id}/blobs",
        slice: "FB07",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "readRunBlob",
        method: "GET",
        path: "/api/v1/runs/{id}/blobs/{blobHash}",
        slice: "FB07",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "listRunArtifacts",
        method: "GET",
        path: "/api/v1/runs/{id}/artifacts",
        slice: "FB07",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "downloadRunArtifacts",
        method: "GET",
        path: "/api/v1/runs/{id}/artifacts/download",
        slice: "FB07",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "listRunFiles",
        method: "GET",
        path: "/api/v1/runs/{id}/files",
        slice: "FB07",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "listRunCommits",
        method: "GET",
        path: "/api/v1/runs/{id}/commits",
        slice: "FB07",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "listStageArtifacts",
        method: "GET",
        path: "/api/v1/runs/{id}/stages/{stageId}/artifacts",
        slice: "FB07",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "getStageArtifact",
        method: "GET",
        path: "/api/v1/runs/{id}/stages/{stageId}/artifacts/download",
        slice: "FB07",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
];

pub(crate) fn router<S>(pool: PgPool) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    Router::new().nest(
        "/api/v1",
        artifacts::routes(artifacts::connect::state(pool)),
    )
}

#[cfg(test)]
mod tests {
    use super::OPERATIONS;
    use crate::units::parity::State;

    #[test]
    fn every_fb07_operation_is_an_existing_surface() {
        assert_eq!(OPERATIONS.len(), 9);
        assert!(OPERATIONS.iter().all(|operation| {
            operation.slice == "FB07" && operation.state == State::ExistingSurface
        }));
    }
}
