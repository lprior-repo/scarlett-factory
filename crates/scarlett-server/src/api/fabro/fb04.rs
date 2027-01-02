use crate::units::parity::Operation;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "listRuns",
        method: "GET",
        path: "/api/v1/runs",
        slice: "FB04",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "batchArchiveRuns",
        method: "POST",
        path: "/api/v1/runs/archive",
        slice: "FB04",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "batchDeleteRuns",
        method: "POST",
        path: "/api/v1/runs/delete",
        slice: "FB04",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "batchUnarchiveRuns",
        method: "POST",
        path: "/api/v1/runs/unarchive",
        slice: "FB04",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "resolveRun",
        method: "GET",
        path: "/api/v1/runs/resolve",
        slice: "FB04",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "retrieveRun",
        method: "GET",
        path: "/api/v1/runs/{id}",
        slice: "FB04",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "updateRun",
        method: "PATCH",
        path: "/api/v1/runs/{id}",
        slice: "FB04",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "deleteRun",
        method: "DELETE",
        path: "/api/v1/runs/{id}",
        slice: "FB04",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "linkRunParent",
        method: "PUT",
        path: "/api/v1/runs/{id}/parent",
        slice: "FB04",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "unlinkRunParent",
        method: "DELETE",
        path: "/api/v1/runs/{id}/parent",
        slice: "FB04",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "archiveRun",
        method: "POST",
        path: "/api/v1/runs/{id}/archive",
        slice: "FB04",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "unarchiveRun",
        method: "POST",
        path: "/api/v1/runs/{id}/unarchive",
        slice: "FB04",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Fabro,
        operation: "retrieveRunSettings",
        method: "GET",
        path: "/api/v1/runs/{id}/settings",
        slice: "FB04",
        state: crate::units::parity::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
];

#[cfg(test)]
mod tests {
    use super::OPERATIONS;

    #[test]
    fn every_fb04_operation_has_a_production_surface() {
        assert_eq!(OPERATIONS.len(), 13);
        assert!(
            OPERATIONS.iter().all(|operation| {
                operation.state == crate::units::parity::State::ExistingSurface
            })
        );
    }
}
