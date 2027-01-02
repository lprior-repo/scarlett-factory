#[cfg(test)]
use axum::Router;

use crate::units::parity::Operation;
#[cfg(test)]
use crate::units::parity::typed501_router_for;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "cancelRun",
        method: "POST",
        path: "/api/v1/runs/{id}/cancel",
        slice: "FB05",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "steerRun",
        method: "POST",
        path: "/api/v1/runs/{id}/steer",
        slice: "FB05",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "interruptRun",
        method: "POST",
        path: "/api/v1/runs/{id}/interrupt",
        slice: "FB05",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "startRun",
        method: "POST",
        path: "/api/v1/runs/{id}/start",
        slice: "FB05",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "approveRun",
        method: "POST",
        path: "/api/v1/runs/{id}/approve",
        slice: "FB05",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "denyRun",
        method: "POST",
        path: "/api/v1/runs/{id}/deny",
        slice: "FB05",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "pauseRun",
        method: "POST",
        path: "/api/v1/runs/{id}/pause",
        slice: "FB05",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "unpauseRun",
        method: "POST",
        path: "/api/v1/runs/{id}/unpause",
        slice: "FB05",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "retryRun",
        method: "POST",
        path: "/api/v1/runs/{id}/retry",
        slice: "FB05",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "rewindRun",
        method: "POST",
        path: "/api/v1/runs/{id}/rewind",
        slice: "FB05",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "forkRun",
        method: "POST",
        path: "/api/v1/runs/{id}/fork",
        slice: "FB05",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "getRunTimeline",
        method: "GET",
        path: "/api/v1/runs/{id}/timeline",
        slice: "FB05",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "listRunQuestions",
        method: "GET",
        path: "/api/v1/runs/{id}/questions",
        slice: "FB05",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "submitRunAnswer",
        method: "POST",
        path: "/api/v1/runs/{id}/questions/{qid}/answer",
        slice: "FB05",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
];

#[cfg(test)]
pub(crate) fn router() -> Router {
    crate::units::parity::existing_surface_router_for(OPERATIONS)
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
    async fn every_fb05_operation_is_an_existing_surface() {
        assert_eq!(OPERATIONS.len(), 14);
        assert!(OPERATIONS.iter().all(|operation| {
            operation.slice == "FB05"
                && operation.state == crate::units::parity::State::ExistingSurface
                && !operation.public
        }));
        let app = router();
        for operation in OPERATIONS {
            let request = Request::builder()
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
        let registered = crate::units::parity::OPERATIONS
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
