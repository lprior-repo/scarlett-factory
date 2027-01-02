#[cfg(test)]
use axum::Router;

use crate::units::parity::Operation;
#[cfg(test)]
use crate::units::parity::typed501_router_for;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "getInstallSession",
        method: "GET",
        path: "/install/session",
        slice: "FB02",
        state: crate::units::parity::State::Typed501,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "testInstallLlmCredentials",
        method: "POST",
        path: "/install/llm/test",
        slice: "FB02",
        state: crate::units::parity::State::Typed501,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "putInstallLlm",
        method: "PUT",
        path: "/install/llm",
        slice: "FB02",
        state: crate::units::parity::State::Typed501,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "putInstallServer",
        method: "PUT",
        path: "/install/server",
        slice: "FB02",
        state: crate::units::parity::State::Typed501,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "testInstallObjectStore",
        method: "POST",
        path: "/install/object-store/test",
        slice: "FB02",
        state: crate::units::parity::State::Typed501,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "putInstallObjectStore",
        method: "PUT",
        path: "/install/object-store",
        slice: "FB02",
        state: crate::units::parity::State::Typed501,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "testInstallSandbox",
        method: "POST",
        path: "/install/sandbox/test",
        slice: "FB02",
        state: crate::units::parity::State::Typed501,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "putInstallSandbox",
        method: "PUT",
        path: "/install/sandbox",
        slice: "FB02",
        state: crate::units::parity::State::Typed501,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "testInstallGithubToken",
        method: "POST",
        path: "/install/github/token/test",
        slice: "FB02",
        state: crate::units::parity::State::Typed501,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "putInstallGithubToken",
        method: "PUT",
        path: "/install/github/token",
        slice: "FB02",
        state: crate::units::parity::State::Typed501,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "createInstallGithubAppManifest",
        method: "POST",
        path: "/install/github/app/manifest",
        slice: "FB02",
        state: crate::units::parity::State::Typed501,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "completeInstallGithubAppRedirect",
        method: "GET",
        path: "/install/github/app/redirect",
        slice: "FB02",
        state: crate::units::parity::State::Typed501,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "finishInstall",
        method: "POST",
        path: "/install/finish",
        slice: "FB02",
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
    async fn every_fb02_operation_reaches_its_typed_slice() -> Result<(), Box<dyn std::error::Error>>
    {
        assert_eq!(OPERATIONS.len(), 13);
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
