use crate::units::contract::Operation;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "listSecrets",
        method: "GET",
        path: "/api/v1/secrets",
        slice: "FB13",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "createSecret",
        method: "POST",
        path: "/api/v1/secrets",
        slice: "FB13",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "deleteSecretByName",
        method: "DELETE",
        path: "/api/v1/secrets",
        slice: "FB13",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "listVariables",
        method: "GET",
        path: "/api/v1/variables",
        slice: "FB13",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "createVariable",
        method: "POST",
        path: "/api/v1/variables",
        slice: "FB13",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "getVariable",
        method: "GET",
        path: "/api/v1/variables/{name}",
        slice: "FB13",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "updateVariable",
        method: "PUT",
        path: "/api/v1/variables/{name}",
        slice: "FB13",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::RunApi,
        operation: "deleteVariable",
        method: "DELETE",
        path: "/api/v1/variables/{name}",
        slice: "FB13",
        state: crate::units::contract::State::ExistingSurface,
        public: false,
        body_limit: 4718592,
    },
];

#[cfg(test)]
mod tests {
    use super::OPERATIONS;
    use crate::units::contract::{Family, State, find, sample_path};

    #[test]
    fn every_configuration_operation_is_registered_as_an_existing_surface() {
        assert_eq!(OPERATIONS.len(), 8);
        let mut pairs = std::collections::BTreeSet::new();
        for operation in OPERATIONS {
            assert_eq!(operation.family, Family::RunApi);
            assert_eq!(operation.slice, "FB13");
            assert_eq!(operation.state, State::ExistingSurface);
            assert!(!operation.public);
            assert_eq!(operation.body_limit, 4_718_592);
            assert!(pairs.insert((operation.method, operation.path)));
            let method = axum::http::Method::from_bytes(operation.method.as_bytes())
                .unwrap_or_else(|error| panic!("method: {error}"));
            let registered = find(&method, &sample_path(operation.path))
                .unwrap_or_else(|| panic!("missing {} {}", operation.method, operation.path));
            assert_eq!(registered, operation);
        }
    }
}
