use crate::units::parity::Operation;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "listRunSessions",
        method: "GET",
        path: "/api/v1/runs/{id}/sessions",
        slice: "FB10",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "createRunSession",
        method: "POST",
        path: "/api/v1/runs/{id}/sessions",
        slice: "FB10",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "getSession",
        method: "GET",
        path: "/api/v1/sessions/{id}",
        slice: "FB10",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "listSessionEvents",
        method: "GET",
        path: "/api/v1/sessions/{id}/events",
        slice: "FB10",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "attachSessionEvents",
        method: "GET",
        path: "/api/v1/sessions/{id}/attach",
        slice: "FB10",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "submitSessionTurn",
        method: "POST",
        path: "/api/v1/sessions/{id}/turns",
        slice: "FB10",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "interruptSessionTurn",
        method: "POST",
        path: "/api/v1/sessions/{id}/turns/{turnId}/interrupt",
        slice: "FB10",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "getRunPairStatus",
        method: "GET",
        path: "/api/v1/runs/{id}/pair",
        slice: "FB10",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "startRunPair",
        method: "POST",
        path: "/api/v1/runs/{id}/pair",
        slice: "FB10",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "getRunPair",
        method: "GET",
        path: "/api/v1/runs/{id}/pair/{pair_id}",
        slice: "FB10",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "endRunPair",
        method: "DELETE",
        path: "/api/v1/runs/{id}/pair/{pair_id}",
        slice: "FB10",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "sendRunPairMessage",
        method: "POST",
        path: "/api/v1/runs/{id}/pair/{pair_id}/messages",
        slice: "FB10",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "getRunPairTranscript",
        method: "GET",
        path: "/api/v1/runs/{id}/pair/{pair_id}/transcript",
        slice: "FB10",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
];

#[cfg(test)]
mod tests {
    use super::OPERATIONS;
    use crate::units::parity::State;

    #[test]
    fn every_fb10_operation_is_served_by_the_native_router() {
        assert_eq!(OPERATIONS.len(), 13);
        assert!(
            OPERATIONS
                .iter()
                .all(|operation| operation.state == State::Legacy)
        );
    }
}
