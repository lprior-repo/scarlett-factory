use std::future::Future;
use std::pin::Pin;

use axum::body::Body;
use axum::extract::Request;
use axum::http::request::Parts;
use sqlx::PgPool;
use tokio::runtime::Handle;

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

pub struct PrincipalAccess {
    pool: PgPool,
}

impl PrincipalAccess {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    async fn principal(&self, parts: &Parts) -> Result<ApiPrincipal, SystemError> {
        let pool = self.pool.clone();
        let request = Request::from_parts(parts.clone(), Body::empty());
        let runtime = Handle::current();
        let principal = tokio::task::spawn_blocking(move || {
            runtime.block_on(ApiPrincipal::resolve(
                &pool,
                &request,
                std::time::SystemTime::now().into(),
            ))
        })
        .await
        .map_err(|error| SystemError::Store(error.to_string()))??;
        if matches!(principal.kind(), PrincipalKind::Worker { .. }) {
            return Err(ApiError::unauthorized().into());
        }
        Ok(principal)
    }
}

impl ProjectAccess for PrincipalAccess {
    fn reader<'a>(&'a self, parts: &'a Parts) -> AccessFuture<'a, ()> {
        Box::pin(async move { self.principal(parts).await.map(drop) })
    }

    fn project<'a>(&'a self, parts: &'a Parts) -> AccessFuture<'a, RequestScope> {
        Box::pin(async move {
            let principal = self.principal(parts).await?;
            let mut values = parts.headers.get_all(ProjectScope::HEADER).iter();
            let requested = match (values.next(), values.next()) {
                (Some(value), None) => Some(value.to_str().unwrap_or_default()),
                _ => None,
            };
            let scope = ProjectScope::resolve(&self.pool, &principal, requested).await?;
            Ok(RequestScope {
                org_id: scope.org_id().to_owned(),
                project_id: scope.project_id().to_string(),
            })
        })
    }
}
