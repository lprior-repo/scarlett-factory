use axum::Router;

use crate::units::{Original, contract::Operation};

pub(crate) use super::voice::LISTEN_BODY_LIMIT;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_SPEAKERS_ROUTE",
        method: "GET",
        path: "/api/agents/:agentId/voice/speakers",
        slice: "MA22",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_SPEAKERS_DEPRECATED_ROUTE",
        method: "GET",
        path: "/api/agents/:agentId/speakers",
        slice: "MA22",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GENERATE_SPEECH_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/voice/speak",
        slice: "MA22",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GENERATE_SPEECH_DEPRECATED_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/speak",
        slice: "MA22",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "TRANSCRIBE_SPEECH_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/voice/listen",
        slice: "MA22",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: LISTEN_BODY_LIMIT,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "TRANSCRIBE_SPEECH_DEPRECATED_ROUTE",
        method: "POST",
        path: "/api/agents/:agentId/listen",
        slice: "MA22",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: LISTEN_BODY_LIMIT,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_LISTENER_ROUTE",
        method: "GET",
        path: "/api/agents/:agentId/voice/listener",
        slice: "MA22",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
];

pub(crate) fn router() -> Router<Original> {
    super::voice::router()
}
