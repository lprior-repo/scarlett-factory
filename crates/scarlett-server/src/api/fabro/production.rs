use std::collections::HashSet;
use std::sync::Arc;

use axum::Router;
use axum::extract::Request;
use axum::http::StatusCode;
use serde_json::Value;
use sqlx::PgPool;

use super::fb14_catalog::registry_catalog;
use super::fb14_credentials::StorageCredentials;
use super::model::{ModelCatalog, ModelOffering};
use super::models::{Caller, CredentialStore};
use super::router as session_router;
use super::sessions::{
    AccessControl, AccessKind, ApiError, ModelDirectory, PgSessionStore, RunDirectory, Scope,
    SessionService, StoreError, TurnEngine, TurnEventSink, TurnFailure, TurnOutcome, TurnRequest,
    TurnRunFuture, TurnRuntimes, Ulid,
};
use crate::units::parity::principal::ApiPrincipal;
use crate::units::{ProjectReads, SandboxEnvKey, factory_catalog_custom_reads, factory_projects};

pub(super) fn router(projects: ProjectReads) -> Router {
    let pool = projects.pool.clone();
    let shared = Arc::new(projects);
    let catalog = registry_catalog();
    let credentials = Arc::new(StorageCredentials::new(
        Arc::clone(&shared),
        Arc::clone(&catalog),
    ));
    let models = Arc::new(SqlCatalog {
        pool: pool.clone(),
        key: shared.sandbox_env_key.clone(),
        hosted: crate::units::factory_custom_providers::hosted_on_platform(),
        catalog: Arc::clone(&catalog),
        credentials: Arc::clone(&credentials),
    });
    let service = SessionService {
        store: PgSessionStore::new(pool.clone()),
        runs: Arc::new(SqlRuns { pool: pool.clone() }),
        models,
        runtimes: Arc::new(TurnRuntimes::new()),
        engine: Arc::new(UnavailableTurnEngine),
    };
    session_router(service, Arc::new(SqlAccess { pool }))
}

struct SqlAccess {
    pool: PgPool,
}

#[async_trait::async_trait]
impl AccessControl for SqlAccess {
    async fn authorize(&self, request: &Request, kind: AccessKind) -> Result<Scope, ApiError> {
        let principal = match request.extensions().get::<ApiPrincipal>() {
            Some(principal) => principal.clone(),
            None => ApiPrincipal::resolve(&self.pool, request, jiff::Timestamp::now())
                .await
                .map_err(principal_error)?,
        };
        let project = request
            .headers()
            .get("x-scarlett-project")
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| ApiError::bad_request("x-scarlett-project header is required"))?;
        let project_id = uuid::Uuid::parse_str(project)
            .map_err(|_| ApiError::not_found("Project not found."))?;
        authorize_principal(&principal, project_id, kind)?;
        let found = factory_projects::get(&self.pool, principal.org_id(), project)
            .await
            .map_err(|error| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
            .is_some();
        if !found {
            return Err(ApiError::not_found("Project not found."));
        }
        Ok(Scope::for_user(
            principal.org_id(),
            project,
            principal.user_id(),
        ))
    }
}

fn principal_error(error: crate::units::parity::ApiError) -> ApiError {
    ApiError::new(error.status(), error.to_string())
}

fn authorize_principal(
    principal: &ApiPrincipal,
    project_id: uuid::Uuid,
    kind: AccessKind,
) -> Result<(), ApiError> {
    if !principal.allows_project(project_id) {
        return Err(ApiError::not_found("Project not found."));
    }
    if kind == AccessKind::RunManagement {
        principal.require_user().map_err(principal_error)?;
    }
    Ok(())
}

struct SqlRuns {
    pool: PgPool,
}

#[async_trait::async_trait]
impl RunDirectory for SqlRuns {
    async fn contains(&self, scope: &Scope, run_id: &Ulid) -> Result<bool, StoreError> {
        let run = run_id
            .as_str()
            .parse::<ulid::Ulid>()
            .map_err(|error| StoreError::Persistence(error.to_string()))?;
        let run_scope = scarlett_runtime::api_runs::Scope::new(
            scope.org_id.as_ref(),
            scope.project_id.as_ref(),
        )
        .map_err(|error| StoreError::Persistence(error.to_string()))?;
        match scarlett_runtime::api_runs::run_exists(
            &self.pool,
            &run_scope,
            scarlett_runtime::api_runs::ulid_to_uuid(run),
        )
        .await
        {
            Ok(exists) => Ok(exists),
            Err(scarlett_runtime::api_runs::ApiRunError::NotFound) => Ok(false),
            Err(error) => Err(StoreError::Persistence(error.to_string())),
        }
    }
}

struct SqlCatalog {
    pool: PgPool,
    key: SandboxEnvKey,
    hosted: bool,
    catalog: Arc<super::models::Catalog>,
    credentials: Arc<StorageCredentials>,
}

#[async_trait::async_trait]
impl ModelDirectory for SqlCatalog {
    async fn resolve(&self, scope: &Scope) -> Result<(ModelCatalog, HashSet<String>), ApiError> {
        let caller = Caller {
            org_id: scope.org_id.to_string(),
            user_id: scope.user_id.to_string(),
            project_id: scope.project_id.to_string(),
        };
        let configured = self
            .credentials
            .configured(&caller)
            .await
            .map_err(|error| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, error))?;
        let mut eligible = configured
            .iter()
            .filter(|credential| credential.issue.is_none())
            .map(|credential| credential.provider.clone())
            .collect::<HashSet<_>>();
        let custom = factory_catalog_custom_reads::list_initialized(
            &self.pool,
            factory_catalog_custom_reads::ReadScope::Both {
                org_id: scope.org_id.as_ref(),
                user_id: scope.user_id.as_ref(),
            },
            self.hosted,
            &self.key,
        )
        .await
        .map_err(|error| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, error.message()))?;
        let mut offerings = Vec::new();
        for provider in &self.catalog.providers {
            if !provider.enabled || !provider.listed {
                continue;
            }
            for (index, model) in provider.models.iter().enumerate() {
                offerings.push(ModelOffering {
                    provider: provider.id.clone(),
                    model: model.id.clone(),
                    aliases: model.aliases.clone(),
                    api_model: None,
                    priority: provider
                        .priority
                        .saturating_add(i32::try_from(index).unwrap_or(i32::MAX)),
                    default: provider.default_model.as_deref() == Some(model.id.as_str()),
                    enabled: true,
                });
            }
        }
        for provider in custom {
            if provider.has_api_key() && provider.is_callable() {
                eligible.insert(provider.id.clone());
            }
            for (index, model) in provider.models.iter().enumerate() {
                let Some(model) = model.as_str() else {
                    continue;
                };
                offerings.push(ModelOffering {
                    provider: provider.id.clone(),
                    model: model.to_owned(),
                    aliases: Vec::new(),
                    api_model: None,
                    priority: i32::try_from(offerings.len()).unwrap_or(i32::MAX),
                    default: index == 0,
                    enabled: true,
                });
            }
        }
        let project = factory_projects::get(&self.pool, &caller.org_id, &caller.project_id)
            .await
            .map_err(|error| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
            .ok_or_else(|| ApiError::not_found("Project not found."))?;
        if let Some(default) = project
            .get("project")
            .and_then(|project| project.get("defaultModelId"))
            .and_then(Value::as_str)
        {
            for offering in &mut offerings {
                offering.default = offering.model == default
                    || format!("{}/{}", offering.provider, offering.model) == default;
            }
        }
        Ok((
            ModelCatalog {
                offerings,
                provider_aliases: self
                    .catalog
                    .providers
                    .iter()
                    .flat_map(|provider| {
                        provider
                            .aliases
                            .iter()
                            .map(|alias| (alias.clone(), provider.id.clone()))
                            .collect::<Vec<_>>()
                    })
                    .collect(),
            },
            eligible,
        ))
    }
}

struct UnavailableTurnEngine;

impl TurnEngine for UnavailableTurnEngine {
    fn run(
        &self,
        _request: TurnRequest,
        _events: TurnEventSink,
        cancel: tokio_util::sync::CancellationToken,
    ) -> TurnRunFuture {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return TurnOutcome::Interrupted;
            }
            TurnOutcome::Failed(TurnFailure {
                error: "Native Fabro coding-agent runtime is unavailable: no sandbox-backed agent adapter is configured.".to_owned(),
                output: None,
                code: "agent_error",
                retryable: false,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::UnavailableTurnEngine;
    use crate::units::fabro::sessions::{
        Scope, TurnEngine, TurnEventSink, TurnOutcome, TurnRequest, Ulid,
    };

    fn sink() -> TurnEventSink {
        Arc::new(|_, _| Box::pin(async { Err("unavailable engine emitted an event".to_owned()) }))
    }

    fn request() -> TurnRequest {
        TurnRequest {
            scope: Scope::new("org", "project"),
            run_id: Ulid::new(),
            session_id: Ulid::new(),
            turn_id: Ulid::new(),
            input: "implement a feature".to_owned(),
            model: None,
            provider: None,
        }
    }

    #[tokio::test]
    async fn unavailable_agent_fails_without_fabricating_output() {
        let outcome = UnavailableTurnEngine
            .run(
                request(),
                sink(),
                tokio_util::sync::CancellationToken::new(),
            )
            .await;
        let TurnOutcome::Failed(failure) = outcome else {
            panic!("missing agent runtime must fail the turn");
        };
        assert_eq!(failure.code, "agent_error");
        assert!(!failure.retryable);
        assert_eq!(failure.output, None);
        assert!(failure.error.contains("coding-agent runtime"));
    }

    #[tokio::test]
    async fn cancelled_unavailable_agent_turn_is_interrupted() {
        let cancel = tokio_util::sync::CancellationToken::new();
        cancel.cancel();
        let outcome = UnavailableTurnEngine.run(request(), sink(), cancel).await;
        assert!(matches!(outcome, TurnOutcome::Interrupted));
    }
}
