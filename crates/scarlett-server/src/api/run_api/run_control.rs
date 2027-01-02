#[cfg(test)]
use axum::Router;

use crate::units::contract::Operation;
#[cfg(test)]
use crate::units::contract::typed501_router_for;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "cancelRun",
        method: "POST",
        path: "/api/v1/runs/{id}/cancel",
        slice: "FB05",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "steerRun",
        method: "POST",
        path: "/api/v1/runs/{id}/steer",
        slice: "FB05",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "interruptRun",
        method: "POST",
        path: "/api/v1/runs/{id}/interrupt",
        slice: "FB05",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "startRun",
        method: "POST",
        path: "/api/v1/runs/{id}/start",
        slice: "FB05",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "approveRun",
        method: "POST",
        path: "/api/v1/runs/{id}/approve",
        slice: "FB05",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "denyRun",
        method: "POST",
        path: "/api/v1/runs/{id}/deny",
        slice: "FB05",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "pauseRun",
        method: "POST",
        path: "/api/v1/runs/{id}/pause",
        slice: "FB05",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "unpauseRun",
        method: "POST",
        path: "/api/v1/runs/{id}/unpause",
        slice: "FB05",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "retryRun",
        method: "POST",
        path: "/api/v1/runs/{id}/retry",
        slice: "FB05",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "rewindRun",
        method: "POST",
        path: "/api/v1/runs/{id}/rewind",
        slice: "FB05",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "forkRun",
        method: "POST",
        path: "/api/v1/runs/{id}/fork",
        slice: "FB05",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "getRunTimeline",
        method: "GET",
        path: "/api/v1/runs/{id}/timeline",
        slice: "FB05",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "listRunQuestions",
        method: "GET",
        path: "/api/v1/runs/{id}/questions",
        slice: "FB05",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "submitRunAnswer",
        method: "POST",
        path: "/api/v1/runs/{id}/questions/{qid}/answer",
        slice: "FB05",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
];

#[cfg(test)]
pub(crate) fn router() -> Router {
    crate::units::contract::existing_surface_router_for(OPERATIONS)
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
    async fn every_run_control_operation_is_an_existing_surface() {
        assert_eq!(OPERATIONS.len(), 14);
        assert!(OPERATIONS.iter().all(|operation| {
            operation.slice == "FB05"
                && operation.state == crate::units::contract::State::ExistingSurface
                && !operation.public
        }));
        let app = router();
        for operation in OPERATIONS {
            let request = Request::builder()
                .extension(crate::connection_metadata::loopback())
                .method(operation.method)
                .uri(sample_path(operation.path))
                .body(Body::empty())
                .expect("valid request");
            let response = app.clone().oneshot(request).await.expect("router responds");
            assert_eq!(
                response.status(),
                StatusCode::NOT_FOUND,
                "{} {}",
                operation.method,
                operation.path
            );
        }
    }

    #[test]
    fn fb05_registry_matches_the_production_control_routes() {
        let registered = crate::units::contract::OPERATIONS
            .iter()
            .filter(|operation| operation.slice == "FB05")
            .map(|operation| (operation.operation, operation.method, operation.path))
            .collect::<std::collections::HashSet<_>>();
        let local = OPERATIONS
            .iter()
            .map(|operation| (operation.operation, operation.method, operation.path))
            .collect::<std::collections::HashSet<_>>();
        let production = super::super::control::ROUTES
            .iter()
            .map(|route| (route.operation, route.method, route.path))
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(registered, local);
        assert_eq!(local, production);
    }
}
