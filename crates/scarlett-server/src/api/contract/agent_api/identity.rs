#[cfg(test)]
use axum::Router;

use crate::units::contract::Operation;
#[cfg(test)]
use crate::units::contract::typed501_router_for;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_AUTH_CAPABILITIES_ROUTE",
        method: "GET",
        path: "/api/auth/capabilities",
        slice: "MA19",
        state: crate::units::contract::State::Legacy,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_CURRENT_USER_ROUTE",
        method: "GET",
        path: "/api/auth/me",
        slice: "MA19",
        state: crate::units::contract::State::Legacy,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_SSO_LOGIN_ROUTE",
        method: "GET",
        path: "/api/auth/sso/login",
        slice: "MA19",
        state: crate::units::contract::State::Legacy,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_SSO_CALLBACK_ROUTE",
        method: "GET",
        path: "/api/auth/sso/callback",
        slice: "MA19",
        state: crate::units::contract::State::Legacy,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "POST_LOGOUT_ROUTE",
        method: "POST",
        path: "/api/auth/logout",
        slice: "MA19",
        state: crate::units::contract::State::Legacy,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "POST_REFRESH_ROUTE",
        method: "POST",
        path: "/api/auth/refresh",
        slice: "MA19",
        state: crate::units::contract::State::Legacy,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "POST_CREDENTIALS_SIGN_IN_ROUTE",
        method: "POST",
        path: "/api/auth/credentials/sign-in",
        slice: "MA19",
        state: crate::units::contract::State::Legacy,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "POST_CREDENTIALS_SIGN_UP_ROUTE",
        method: "POST",
        path: "/api/auth/credentials/sign-up",
        slice: "MA19",
        state: crate::units::contract::State::Legacy,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_ROLE_PERMISSIONS_ROUTE",
        method: "GET",
        path: "/api/auth/roles/:roleId/permissions",
        slice: "MA19",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_PERMISSION_PATTERNS_ROUTE",
        method: "GET",
        path: "/api/auth/permission-patterns",
        slice: "MA19",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_SYSTEM_PACKAGES_ROUTE",
        method: "GET",
        path: "/api/system/packages",
        slice: "MA19",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_API_SCHEMA_ROUTE",
        method: "GET",
        path: "/api/system/api-schema",
        slice: "MA19",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
];

#[cfg(test)]
pub(crate) fn router() -> Router {
    typed501_router_for(OPERATIONS)
}

#[cfg(test)]
mod tests {
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;

    use super::{OPERATIONS, router};
    use crate::units::contract::sample_path;

    #[tokio::test]
    async fn non_typed_contract_operations_are_left_to_their_existing_handlers()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(OPERATIONS.len(), 12);
        let app = router();
        for operation in OPERATIONS
            .iter()
            .filter(|operation| operation.state != crate::units::contract::State::Typed501)
        {
            let request = Request::builder()
                .extension(crate::connection_metadata::loopback())
                .method(operation.method)
                .uri(sample_path(operation.path))
                .body(Body::empty())?;
            let response = app.clone().oneshot(request).await?;
            assert_eq!(
                response.status(),
                StatusCode::NOT_FOUND,
                "{} {}",
                operation.method,
                operation.path
            );
        }
        Ok(())
    }
}
