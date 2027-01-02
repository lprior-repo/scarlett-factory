#[cfg(test)]
use axum::Router;

use crate::units::parity::Operation;
#[cfg(test)]
use crate::units::parity::typed501_router_for;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "listRunSessions",
        method: "GET",
        path: "/api/v1/runs/{id}/sessions",
        slice: "FB10",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "createRunSession",
        method: "POST",
        path: "/api/v1/runs/{id}/sessions",
        slice: "FB10",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "getSession",
        method: "GET",
        path: "/api/v1/sessions/{id}",
        slice: "FB10",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "listSessionEvents",
        method: "GET",
        path: "/api/v1/sessions/{id}/events",
        slice: "FB10",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "attachSessionEvents",
        method: "GET",
        path: "/api/v1/sessions/{id}/attach",
        slice: "FB10",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "submitSessionTurn",
        method: "POST",
        path: "/api/v1/sessions/{id}/turns",
        slice: "FB10",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "interruptSessionTurn",
        method: "POST",
        path: "/api/v1/sessions/{id}/turns/{turnId}/interrupt",
        slice: "FB10",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "getRunPairStatus",
        method: "GET",
        path: "/api/v1/runs/{id}/pair",
        slice: "FB10",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "startRunPair",
        method: "POST",
        path: "/api/v1/runs/{id}/pair",
        slice: "FB10",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "getRunPair",
        method: "GET",
        path: "/api/v1/runs/{id}/pair/{pair_id}",
        slice: "FB10",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "endRunPair",
        method: "DELETE",
        path: "/api/v1/runs/{id}/pair/{pair_id}",
        slice: "FB10",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "sendRunPairMessage",
        method: "POST",
        path: "/api/v1/runs/{id}/pair/{pair_id}/messages",
        slice: "FB10",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "getRunPairTranscript",
        method: "GET",
        path: "/api/v1/runs/{id}/pair/{pair_id}/transcript",
        slice: "FB10",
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
    async fn every_fb10_operation_reaches_its_typed_slice() -> Result<(), Box<dyn std::error::Error>>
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
