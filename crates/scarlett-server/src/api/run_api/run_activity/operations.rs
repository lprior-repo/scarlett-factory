use crate::units::contract::Operation;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "getRunState",
        method: "GET",
        path: "/api/v1/runs/{id}/state",
        slice: "FB06",
        state: crate::units::contract::State::ExplicitDispatch,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "getRunLogs",
        method: "GET",
        path: "/api/v1/runs/{id}/logs",
        slice: "FB06",
        state: crate::units::contract::State::ExplicitDispatch,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "listRunEvents",
        method: "GET",
        path: "/api/v1/runs/{id}/events",
        slice: "FB06",
        state: crate::units::contract::State::ExplicitDispatch,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "attachRunEvents",
        method: "GET",
        path: "/api/v1/runs/{id}/attach",
        slice: "FB06",
        state: crate::units::contract::State::ExplicitDispatch,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "getRunStageCommandLog",
        method: "GET",
        path: "/api/v1/runs/{id}/stages/{stageId}/logs/output",
        slice: "FB06",
        state: crate::units::contract::State::ExplicitDispatch,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "listRunStages",
        method: "GET",
        path: "/api/v1/runs/{id}/stages",
        slice: "FB06",
        state: crate::units::contract::State::ExplicitDispatch,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "getRunStageContextWindow",
        method: "GET",
        path: "/api/v1/runs/{id}/stages/{stageId}/context-window",
        slice: "FB06",
        state: crate::units::contract::State::ExplicitDispatch,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "attachEvents",
        method: "GET",
        path: "/api/v1/attach",
        slice: "FB06",
        state: crate::units::contract::State::ExplicitDispatch,
        public: false,
        body_limit: 4718592,
    },
];

#[cfg(test)]
mod tests {
    use super::OPERATIONS;
    use crate::units::contract::{Family, State};

    #[test]
    fn every_run_activity_operation_dispatches_to_its_handlers() {
        assert_eq!(OPERATIONS.len(), 8);
        for operation in OPERATIONS {
            assert_eq!(operation.family, Family::RunApi);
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
