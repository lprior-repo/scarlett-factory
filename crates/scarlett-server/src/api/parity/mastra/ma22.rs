use axum::Router;

use crate::units::{Original, parity::Operation};

pub(crate) use super::voice::LISTEN_BODY_LIMIT;
#[cfg(test)]
use crate::units::parity::typed501_router_for;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_SPEAKERS_ROUTE",
        method: "GET",
        path: "/api/agents/:agentId/voice/speakers",
        slice: "MA22",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_SPEAKERS_DEPRECATED_ROUTE",
        method: "GET",
        path: "/api/agents/:agentId/speakers",
        slice: "MA22",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GENERATE_SPEECH_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/voice/speak",
        slice: "MA22",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GENERATE_SPEECH_DEPRECATED_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/speak",
        slice: "MA22",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "TRANSCRIBE_SPEECH_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/voice/listen",
        slice: "MA22",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: LISTEN_BODY_LIMIT,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "TRANSCRIBE_SPEECH_DEPRECATED_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/listen",
        slice: "MA22",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_LISTENER_ROUTE",
        method: "GET",
        path: "/api/agents/:agentId/voice/listener",
        slice: "MA22",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
];

pub(crate) fn router() -> Router<Original> {
    super::voice::router()
}

#[cfg(test)]
pub(crate) fn typed501_router() -> Router {
    typed501_router_for(OPERATIONS)
}

#[cfg(test)]
mod tests {
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;

    use super::{OPERATIONS, typed501_router};
    use crate::units::parity::sample_path;

    #[tokio::test]
    async fn every_ma22_operation_reaches_its_typed_slice() -> Result<(), Box<dyn std::error::Error>>
    {
        assert_eq!(OPERATIONS.len(), 7);
        let app = typed501_router();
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
