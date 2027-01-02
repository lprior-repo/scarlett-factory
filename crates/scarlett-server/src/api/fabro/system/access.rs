use std::future::Future;
use std::pin::Pin;

use axum::http::request::Parts;

use super::SystemError;
use crate::units::parity::{ApiError, ApiPrincipal, PrincipalKind, ProjectScope};

pub type AccessFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, SystemError>> + Send + 'a>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestScope {
    pub org_id: String,
    pub project_id: String,
}

pub trait ProjectAccess: Send + Sync {
    fn reader<'a>(&'a self, parts: &'a Parts) -> AccessFuture<'a, ()>;
    fn project<'a>(&'a self, parts: &'a Parts) -> AccessFuture<'a, RequestScope>;
}

pub struct PrincipalAccess;

impl PrincipalAccess {
    pub fn new() -> Self {
        Self
    }

    fn principal(parts: &Parts) -> Result<ApiPrincipal, SystemError> {
        let principal = parts
            .extensions
            .get::<ApiPrincipal>()
            .cloned()
            .ok_or_else(ApiError::unauthorized)?;
        if matches!(principal.kind(), PrincipalKind::Worker { .. }) {
            return Err(ApiError::forbidden().into());
        }
        Ok(principal)
    }
}

impl ProjectAccess for PrincipalAccess {
    fn reader<'a>(&'a self, parts: &'a Parts) -> AccessFuture<'a, ()> {
        Box::pin(async move { Self::principal(parts).map(drop) })
    }

    fn project<'a>(&'a self, parts: &'a Parts) -> AccessFuture<'a, RequestScope> {
        Box::pin(async move {
            Self::principal(parts)?;
            let scope = parts.extensions.get::<ProjectScope>().ok_or_else(|| {
                ApiError::bad_request("Select a project with X-Scarlett-Project.")
            })?;
            Ok(RequestScope {
                org_id: scope.org_id().to_owned(),
                project_id: scope.project_id().to_string(),
            })
        })
    }
}
