#[cfg(test)]
use axum::Router;

use crate::units::parity::Operation;
#[cfg(test)]
use crate::units::parity::typed501_router_for;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "getRunState",
        method: "GET",
        path: "/api/v1/runs/{id}/state",
        slice: "FB06",
        state: crate::units::parity::State::ExplicitDispatch,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "getRunLogs",
        method: "GET",
        path: "/api/v1/runs/{id}/logs",
        slice: "FB06",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "listRunEvents",
        method: "GET",
        path: "/api/v1/runs/{id}/events",
        slice: "FB06",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "attachRunEvents",
        method: "GET",
        path: "/api/v1/runs/{id}/attach",
        slice: "FB06",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "getRunStageCommandLog",
        method: "GET",
        path: "/api/v1/runs/{id}/stages/{stageId}/logs/output",
        slice: "FB06",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "listRunStages",
        method: "GET",
        path: "/api/v1/runs/{id}/stages",
        slice: "FB06",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "getRunStageContextWindow",
        method: "GET",
        path: "/api/v1/runs/{id}/stages/{stageId}/context-window",
        slice: "FB06",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "attachEvents",
        method: "GET",
        path: "/api/v1/attach",
        slice: "FB06",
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
    async fn every_fb06_operation_reaches_its_typed_slice() -> Result<(), Box<dyn std::error::Error>>
    {
        assert_eq!(OPERATIONS.len(), 8);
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
