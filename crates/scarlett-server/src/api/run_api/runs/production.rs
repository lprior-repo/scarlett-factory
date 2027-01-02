use async_trait::async_trait;
use axum::extract::Request;
use sqlx::PgPool;
use uuid::Uuid;

use crate::units::ProjectReads;
use crate::units::run_api::runs::access::{Access, Caller, CallerKind, Scope};
use crate::units::run_api::runs::{ApiError, RunId};
use crate::units::contract::{ApiPrincipal, PrincipalKind, ProjectScope};

fn parity_error(error: crate::units::contract::ApiError) -> ApiError {
    let status = error.status();
    let mut converted = ApiError::new(status, error.to_string());
    if let crate::units::contract::ApiError::Http(error) = error
        && let Some(code) = error.code
    {
        converted = converted.with_code(code);
    }
    converted
}

#[derive(Clone)]
pub struct ProductionAccess;

pub struct ProductionCaller {
    principal: ApiPrincipal,
    scope: ProjectScope,
    pool: PgPool,
}

impl Access for ProductionAccess {
    fn authenticate(&self, request: &Request) -> Result<Box<dyn Caller>, ApiError> {
        let principal = request
            .extensions()
            .get::<ApiPrincipal>()
            .cloned()
            .ok_or_else(ApiError::unauthorized)?;
        let scope = request
            .extensions()
            .get::<ProjectScope>()
            .cloned()
            .ok_or_else(|| ApiError::internal("Project scope missing"))?;
        let pool = request
            .extensions()
            .get::<PgPool>()
            .cloned()
            .or_else(|| {
                request
                    .extensions()
                    .get::<ProjectReads>()
                    .map(|projects| projects.pool.clone())
            })
            .ok_or_else(|| ApiError::internal("Project lookup failed"))?;
        Ok(Box::new(ProductionCaller {
            principal,
            scope,
            pool,
        }))
    }
}

#[async_trait]
impl Caller for ProductionCaller {
    fn kind(&self) -> CallerKind {
        match self.principal.kind() {
            PrincipalKind::Worker { run_id, .. } => CallerKind::Worker {
                run: RunId::from_u128(run_id.as_u128()),
                run_tools: self.principal.run_tools(),
            },
            _ => CallerKind::User,
        }
    }

    async fn scope(&self, project: &str) -> Result<Scope, ApiError> {
        let project_id = Uuid::parse_str(project).map_err(|_| {
            ApiError::not_found("Project not found.").with_code("project_not_found")
        })?;
        if project_id != self.scope.project_id() {
            return Err(ApiError::not_found("Project not found.").with_code("project_not_found"));
        }
        let scope = ProjectScope::resolve(&self.pool, &self.principal, Some(project))
            .await
            .map_err(parity_error)?;
        Ok(Scope::new(scope.org_id(), scope.project_id()))
    }
}
