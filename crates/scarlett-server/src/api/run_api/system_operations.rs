use axum::Router;

use super::system;
use crate::units::{ProjectReads, contract::Operation};

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "getSystemInfo",
        method: "GET",
        path: "/api/v1/system/info",
        slice: "FB16",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "getSystemResources",
        method: "GET",
        path: "/api/v1/system/resources",
        slice: "FB16",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "getSystemIntegrations",
        method: "GET",
        path: "/api/v1/system/integrations",
        slice: "FB16",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "getSystemDiskUsage",
        method: "GET",
        path: "/api/v1/system/df",
        slice: "FB16",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "getSystemRepairRuns",
        method: "GET",
        path: "/api/v1/system/repair/runs",
        slice: "FB16",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "pruneRuns",
        method: "POST",
        path: "/api/v1/system/prune/runs",
        slice: "FB16",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "retrieveServerSettings",
        method: "GET",
        path: "/api/v1/settings",
        slice: "FB16",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
];

pub(crate) fn router(projects: &ProjectReads) -> Router {
    system::routes(system::production_state(projects))
}
