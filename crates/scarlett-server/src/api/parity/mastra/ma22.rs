use axum::Router;

use crate::units::{Original, parity::Operation};

pub(crate) use super::voice::LISTEN_BODY_LIMIT;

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
        state: crate::units::parity::State::Legacy,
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
        state: crate::units::parity::State::Legacy,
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
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: LISTEN_BODY_LIMIT,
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
mod tests {
    use super::OPERATIONS;

    #[test]
    fn every_ma22_operation_is_registered_as_legacy() {
        assert_eq!(OPERATIONS.len(), 7);
        assert!(
            OPERATIONS
                .iter()
                .all(|operation| operation.state == crate::units::parity::State::Legacy)
        );
    }
}
