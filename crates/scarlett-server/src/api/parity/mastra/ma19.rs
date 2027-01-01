use axum::Router;

use crate::units::parity::{Operation, router_for};

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_AUTH_CAPABILITIES_ROUTE",
        method: "GET",
        path: "/api/auth/capabilities",
        slice: "MA19",
        state: crate::units::parity::State::Legacy,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_CURRENT_USER_ROUTE",
        method: "GET",
        path: "/api/auth/me",
        slice: "MA19",
        state: crate::units::parity::State::Legacy,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_SSO_LOGIN_ROUTE",
        method: "GET",
        path: "/api/auth/sso/login",
        slice: "MA19",
        state: crate::units::parity::State::Legacy,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_SSO_CALLBACK_ROUTE",
        method: "GET",
        path: "/api/auth/sso/callback",
        slice: "MA19",
        state: crate::units::parity::State::Legacy,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "POST_LOGOUT_ROUTE",
        method: "POST",
        path: "/api/auth/logout",
        slice: "MA19",
        state: crate::units::parity::State::Legacy,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "POST_REFRESH_ROUTE",
        method: "POST",
        path: "/api/auth/refresh",
        slice: "MA19",
        state: crate::units::parity::State::Legacy,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "POST_CREDENTIALS_SIGN_IN_ROUTE",
        method: "POST",
        path: "/api/auth/credentials/sign-in",
        slice: "MA19",
        state: crate::units::parity::State::Legacy,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "POST_CREDENTIALS_SIGN_UP_ROUTE",
        method: "POST",
        path: "/api/auth/credentials/sign-up",
        slice: "MA19",
        state: crate::units::parity::State::Legacy,
        public: true,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_ROLE_PERMISSIONS_ROUTE",
        method: "GET",
        path: "/api/auth/roles/:roleId/permissions",
        slice: "MA19",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_PERMISSION_PATTERNS_ROUTE",
        method: "GET",
        path: "/api/auth/permission-patterns",
        slice: "MA19",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_SYSTEM_PACKAGES_ROUTE",
        method: "GET",
        path: "/api/system/packages",
        slice: "MA19",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_API_SCHEMA_ROUTE",
        method: "GET",
        path: "/api/system/api-schema",
        slice: "MA19",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
];

pub(crate) fn router() -> Router {
    router_for(OPERATIONS)
}

#[cfg(test)]
mod tests {
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;

    use super::{OPERATIONS, router};
    use crate::units::parity::sample_path;

    #[tokio::test]
    async fn every_ma19_operation_reaches_its_typed_slice() -> Result<(), Box<dyn std::error::Error>>
    {
        assert_eq!(OPERATIONS.len(), 12);
        let app = router();
        for operation in OPERATIONS {
            let request = Request::builder()
                .method(operation.method)
                .uri(sample_path(operation.path))
                .body(Body::empty())?;
            let response = app.clone().oneshot(request).await?;
            assert_eq!(
                response.status(),
                StatusCode::NOT_IMPLEMENTED,
                "{} {}",
                operation.method,
                operation.path
            );
        }
        Ok(())
    }
}
