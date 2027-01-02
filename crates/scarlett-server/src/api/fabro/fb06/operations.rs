use crate::units::parity::Operation;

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
        state: crate::units::parity::State::ExplicitDispatch,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "listRunEvents",
        method: "GET",
        path: "/api/v1/runs/{id}/events",
        slice: "FB06",
        state: crate::units::parity::State::ExplicitDispatch,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "attachRunEvents",
        method: "GET",
        path: "/api/v1/runs/{id}/attach",
        slice: "FB06",
        state: crate::units::parity::State::ExplicitDispatch,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "getRunStageCommandLog",
        method: "GET",
        path: "/api/v1/runs/{id}/stages/{stageId}/logs/output",
        slice: "FB06",
        state: crate::units::parity::State::ExplicitDispatch,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "listRunStages",
        method: "GET",
        path: "/api/v1/runs/{id}/stages",
        slice: "FB06",
        state: crate::units::parity::State::ExplicitDispatch,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "getRunStageContextWindow",
        method: "GET",
        path: "/api/v1/runs/{id}/stages/{stageId}/context-window",
        slice: "FB06",
        state: crate::units::parity::State::ExplicitDispatch,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "attachEvents",
        method: "GET",
        path: "/api/v1/attach",
        slice: "FB06",
        state: crate::units::parity::State::ExplicitDispatch,
        public: false,
        body_limit: 4718592,
    },
];

#[cfg(test)]
mod tests {
    use super::OPERATIONS;
    use crate::units::parity::{Family, State};

    #[test]
    fn every_fb06_operation_dispatches_to_its_handlers() {
        assert_eq!(OPERATIONS.len(), 8);
        for operation in OPERATIONS {
            assert_eq!(operation.family, Family::Fabro);
            assert_eq!(operation.slice, "FB06");
            assert_eq!(
                operation.state,
                State::ExplicitDispatch,
                "{} {}",
                operation.method,
                operation.path
            );
        }
    }
}
