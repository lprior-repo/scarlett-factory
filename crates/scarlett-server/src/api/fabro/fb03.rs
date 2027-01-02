#[cfg(test)]
use axum::Router;

use crate::units::parity::Operation;
#[cfg(test)]
use crate::units::parity::typed501_router_for;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "createWorkflowVersion",
        method: "POST",
        path: "/api/v1/workflow-versions",
        slice: "FB03",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 2097152,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "createRun",
        method: "POST",
        path: "/api/v1/runs",
        slice: "FB03",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "runPreflight",
        method: "POST",
        path: "/api/v1/preflight",
        slice: "FB03",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "validateRunManifest",
        method: "POST",
        path: "/api/v1/validate",
        slice: "FB03",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "renderWorkflowGraph",
        method: "POST",
        path: "/api/v1/graph/render",
        slice: "FB03",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "retrieveRunGraph",
        method: "GET",
        path: "/api/v1/runs/{id}/graph",
        slice: "FB03",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "retrieveRunGraphSource",
        method: "GET",
        path: "/api/v1/runs/{id}/graph/source",
        slice: "FB03",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "listWorkflows",
        method: "GET",
        path: "/api/v1/workflows",
        slice: "FB03",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "retrieveWorkflow",
        method: "GET",
        path: "/api/v1/workflows/{name}",
        slice: "FB03",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "listWorkflowRuns",
        method: "GET",
        path: "/api/v1/workflows/{name}/runs",
        slice: "FB03",
        state: crate::units::parity::State::Typed501,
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
    use crate::units::parity::sample_path;

    #[tokio::test]
    async fn every_fb03_operation_reaches_its_typed_slice() -> Result<(), Box<dyn std::error::Error>>
    {
        assert_eq!(OPERATIONS.len(), 10);
        let app = router();
        for operation in OPERATIONS
            .iter()
            .filter(|operation| operation.state == crate::units::parity::State::Typed501)
        {
            let request = Request::builder()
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
