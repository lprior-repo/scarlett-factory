#[cfg(test)]
use axum::Router;

use crate::units::parity::Operation;
#[cfg(test)]
use crate::units::parity::typed501_router_for;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "openPetriRun",
        method: "POST",
        path: "/api/v1/runs/{id}/petri/open",
        slice: "FB17",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "releasePetriRun",
        method: "POST",
        path: "/api/v1/runs/{id}/petri/release",
        slice: "FB17",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "listPetriRecords",
        method: "GET",
        path: "/api/v1/runs/{id}/petri/logs/{log}/records",
        slice: "FB17",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "appendPetriRecords",
        method: "POST",
        path: "/api/v1/runs/{id}/petri/logs/{log}/records",
        slice: "FB17",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 268435456,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "writePetriBlob",
        method: "POST",
        path: "/api/v1/runs/{id}/petri/blobs",
        slice: "FB17",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "readPetriBlob",
        method: "GET",
        path: "/api/v1/runs/{id}/petri/blobs/{blobHash}",
        slice: "FB17",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "listPetriPlatformRecords",
        method: "GET",
        path: "/api/v1/runs/{id}/petri/platform-records",
        slice: "FB17",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "appendPetriPlatformRecord",
        method: "POST",
        path: "/api/v1/runs/{id}/petri/platform-records",
        slice: "FB17",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 268435456,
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
    async fn every_fb17_operation_reaches_its_typed_slice() -> Result<(), Box<dyn std::error::Error>>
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
