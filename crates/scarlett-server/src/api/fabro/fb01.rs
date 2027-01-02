#[cfg(test)]
use axum::Router;

use crate::units::parity::Operation;
#[cfg(test)]
use crate::units::parity::typed501_router_for;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "getRoot",
        method: "GET",
        path: "/",
        slice: "FB01",
        state: crate::units::parity::State::ExistingSurface,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "getHealth",
        method: "GET",
        path: "/health",
        slice: "FB01",
        state: crate::units::parity::State::ExistingSurface,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "getApiHealth",
        method: "GET",
        path: "/api/v1/health",
        slice: "FB01",
        state: crate::units::parity::State::Typed501,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "runDiagnostics",
        method: "POST",
        path: "/api/v1/health/diagnostics",
        slice: "FB01",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "getOpenApiSpec",
        method: "GET",
        path: "/api/v1/openapi.json",
        slice: "FB01",
        state: crate::units::parity::State::Typed501,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "getUser",
        method: "GET",
        path: "/api/v1/user",
        slice: "FB01",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "getAuthConfig",
        method: "GET",
        path: "/api/v1/auth/config",
        slice: "FB01",
        state: crate::units::parity::State::Typed501,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "getAuthMe",
        method: "GET",
        path: "/api/v1/auth/me",
        slice: "FB01",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "listAuthSessions",
        method: "GET",
        path: "/api/v1/auth/sessions",
        slice: "FB01",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "deleteAuthSession",
        method: "DELETE",
        path: "/api/v1/auth/sessions/{id}",
        slice: "FB01",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "loginDevToken",
        method: "POST",
        path: "/auth/login/dev-token",
        slice: "FB01",
        state: crate::units::parity::State::Typed501,
        public: true,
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
    async fn every_fb01_operation_reaches_its_typed_slice() -> Result<(), Box<dyn std::error::Error>>
    {
        assert_eq!(OPERATIONS.len(), 11);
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
