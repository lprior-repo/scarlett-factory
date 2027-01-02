use crate::units::contract::Operation;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "listRuns",
        method: "GET",
        path: "/api/v1/runs",
        slice: "FB04",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "batchArchiveRuns",
        method: "POST",
        path: "/api/v1/runs/archive",
        slice: "FB04",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "batchDeleteRuns",
        method: "POST",
        path: "/api/v1/runs/delete",
        slice: "FB04",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "batchUnarchiveRuns",
        method: "POST",
        path: "/api/v1/runs/unarchive",
        slice: "FB04",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "resolveRun",
        method: "GET",
        path: "/api/v1/runs/resolve",
        slice: "FB04",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "retrieveRun",
        method: "GET",
        path: "/api/v1/runs/{id}",
        slice: "FB04",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "updateRun",
        method: "PATCH",
        path: "/api/v1/runs/{id}",
        slice: "FB04",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "deleteRun",
        method: "DELETE",
        path: "/api/v1/runs/{id}",
        slice: "FB04",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "linkRunParent",
        method: "PUT",
        path: "/api/v1/runs/{id}/parent",
        slice: "FB04",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "unlinkRunParent",
        method: "DELETE",
        path: "/api/v1/runs/{id}/parent",
        slice: "FB04",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "archiveRun",
        method: "POST",
        path: "/api/v1/runs/{id}/archive",
        slice: "FB04",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "unarchiveRun",
        method: "POST",
        path: "/api/v1/runs/{id}/unarchive",
        slice: "FB04",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "retrieveRunSettings",
        method: "GET",
        path: "/api/v1/runs/{id}/settings",
        slice: "FB04",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
];

#[cfg(test)]
mod tests {
    use super::OPERATIONS;

    #[test]
    fn every_run_listing_operation_has_a_production_surface() {
        assert_eq!(OPERATIONS.len(), 13);
        assert!(
            OPERATIONS.iter().all(|operation| {
                operation.state == crate::units::contract::State::ExistingSurface
            })
        );
    }
}
