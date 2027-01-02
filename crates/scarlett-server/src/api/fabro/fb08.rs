#[cfg(test)]
use axum::Router;

use crate::units::parity::Operation;
#[cfg(test)]
use crate::units::parity::typed501_router_for;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "generatePreviewUrl",
        method: "POST",
        path: "/api/v1/runs/{id}/preview",
        slice: "FB08",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "createRunSshAccess",
        method: "POST",
        path: "/api/v1/runs/{id}/ssh",
        slice: "FB08",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "listSandboxes",
        method: "GET",
        path: "/api/v1/sandboxes",
        slice: "FB08",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "retrieveSandbox",
        method: "GET",
        path: "/api/v1/sandboxes/{id}",
        slice: "FB08",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "retrieveRunSandbox",
        method: "GET",
        path: "/api/v1/runs/{id}/sandbox",
        slice: "FB08",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "listSandboxServices",
        method: "GET",
        path: "/api/v1/runs/{id}/sandbox/services",
        slice: "FB08",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "createSandboxVncPreview",
        method: "POST",
        path: "/api/v1/runs/{id}/sandbox/vnc",
        slice: "FB08",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "listSandboxFiles",
        method: "GET",
        path: "/api/v1/runs/{id}/sandbox/files",
        slice: "FB08",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "getSandboxFile",
        method: "GET",
        path: "/api/v1/runs/{id}/sandbox/file",
        slice: "FB08",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "putSandboxFile",
        method: "PUT",
        path: "/api/v1/runs/{id}/sandbox/file",
        slice: "FB08",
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
    async fn every_fb08_operation_reaches_its_typed_slice() -> Result<(), Box<dyn std::error::Error>>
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
