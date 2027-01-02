use axum::Router;
use sqlx::PgPool;

use super::artifacts;
use crate::units::contract::Operation;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "writeRunArtifactContent",
        method: "PUT",
        path: "/api/v1/runs/{id}/artifacts/content/{digest}",
        slice: "FB07",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 10485760,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "writeRunBlob",
        method: "POST",
        path: "/api/v1/runs/{id}/blobs",
        slice: "FB07",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "readRunBlob",
        method: "GET",
        path: "/api/v1/runs/{id}/blobs/{blobHash}",
        slice: "FB07",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "listRunArtifacts",
        method: "GET",
        path: "/api/v1/runs/{id}/artifacts",
        slice: "FB07",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "downloadRunArtifacts",
        method: "GET",
        path: "/api/v1/runs/{id}/artifacts/download",
        slice: "FB07",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "listRunFiles",
        method: "GET",
        path: "/api/v1/runs/{id}/files",
        slice: "FB07",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "listRunCommits",
        method: "GET",
        path: "/api/v1/runs/{id}/commits",
        slice: "FB07",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "listStageArtifacts",
        method: "GET",
        path: "/api/v1/runs/{id}/stages/{stageId}/artifacts",
        slice: "FB07",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "getStageArtifact",
        method: "GET",
        path: "/api/v1/runs/{id}/stages/{stageId}/artifacts/download",
        slice: "FB07",
        state: crate::units::contract::State::ExistingSurface,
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
    use crate::units::contract::State;

    #[test]
    fn every_run_artifacts_operation_is_an_existing_surface() {
        assert_eq!(OPERATIONS.len(), 9);
        assert!(OPERATIONS.iter().all(|operation| {
            operation.slice == "FB07" && operation.state == State::ExistingSurface
        }));
    }
}
