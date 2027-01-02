use std::collections::HashSet;
use std::sync::Arc;

use axum::Router;
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::fb14_catalog::registry_catalog;
use super::fb14_credentials::StorageCredentials;
use super::model::{ModelCatalog, ModelOffering};
use super::models::{Caller, CredentialStore};
use super::router as session_router;
use super::sessions::{
    AccessControl, AccessKind, ApiError, ModelDirectory, PgSessionStore, RunDirectory, Scope,
    SessionService, SessionStore, StoreError, TurnEngine, TurnEventSink, TurnFailure, TurnOutcome, TurnRequest,
    TurnRunFuture, TurnRuntimes, Ulid,
};
use crate::units::factory_scarlett_api_agent_controller::{
    ControllerTurnRuntime, Registry, bind_fabro_session, dispatch_fabro_turn,
};
use crate::units::parity::principal::ApiPrincipal;
use crate::units::{ProjectReads, SandboxEnvKey, factory_catalog_custom_reads, factory_projects};

pub(crate) fn router(
    projects: ProjectReads,
    registry: Arc<Registry>,
    runtime: Arc<ControllerTurnRuntime>,
) -> Router {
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
    let store = PgSessionStore::new(pool.clone());
    let recovery_store = store.clone();
    tokio::spawn(async move {
        match recovery_store.recover_unfinished().await {
            Ok(recovered) if recovered > 0 => {
                tracing::warn!(recovered, "recovered unfinished Scarlett session turns")
            }
            Ok(_) => {}
            Err(error) => {
                tracing::error!(%error, "could not recover unfinished Scarlett session turns")
            }
        }
    });
    let service = SessionService {
        store: store.clone(),
        runs: Arc::new(SqlRuns { pool: pool.clone() }),
        models,
        runtimes: TurnRuntimes::new(),
        engine: Arc::new(ControllerTurnEngine {
            registry,
            runtime,
            storage: shared.as_ref().clone(),
        }),
    };
    session_router(service, Arc::new(SqlAccess { pool }))
}

struct SqlAccess {
    pool: PgPool,
}

#[async_trait::async_trait]
impl AccessControl for SqlAccess {
    async fn authorize(
        &self,
        request: crate::request_view::RequestView<'_>,
        kind: AccessKind,
    ) -> Result<Scope, ApiError> {
        let principal = match request.extensions.get::<ApiPrincipal>() {
            Some(principal) => principal.clone(),
            None => {
                let input =
                    crate::units::parity::principal::ResolveInput::extract_view(request);
                ApiPrincipal::resolve_input(&self.pool, input, jiff::Timestamp::now())
                    .await
                    .map_err(principal_error)?
            }
        };
        let project = request
            .headers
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
        let Ok(project_uuid) = uuid::Uuid::parse_str(&scope.project_id) else {
            return Err(ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Session scope project id is not a uuid",
            ));
        };
        let caller = Caller {
            scope: crate::units::parity::ProjectScope::new(scope.org_id.to_string(), project_uuid),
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

#[path = "production_events.rs"]
mod events;
#[path = "production_turn.rs"]
mod turn;

struct ControllerTurnEngine {
    registry: Arc<Registry>,
    runtime: Arc<ControllerTurnRuntime>,
    storage: ProjectReads,
}

impl TurnEngine for ControllerTurnEngine {
    fn run(
        &self,
        request: TurnRequest,
        events: TurnEventSink,
        cancel: tokio_util::sync::CancellationToken,
    ) -> TurnRunFuture {
        let registry = self.registry.clone();
        let runtime = self.runtime.clone();
        let storage = self.storage.clone();
        Box::pin(async move {
            run_controller_turn(request, events, cancel, registry, runtime, storage).await
        })
    }
}

async fn run_controller_turn(
    request: TurnRequest,
    events: TurnEventSink,
    cancel: tokio_util::sync::CancellationToken,
    registry: Arc<Registry>,
    runtime: Arc<ControllerTurnRuntime>,
    storage: ProjectReads,
) -> TurnOutcome {
    if cancel.is_cancelled() {
        return TurnOutcome::Interrupted;
    }
    let (Some(provider), Some(model)) = (request.provider.as_deref(), request.model.as_deref())
    else {
        return turn::failed_turn("Fabro session has no selected model".to_owned(), None);
    };
    if let Err(error) = bind_fabro_session(
        &storage.pool,
        &request.scope.org_id,
        &request.scope.user_id,
        &request.scope.project_id,
        request.session_id.as_str(),
        provider,
        model,
    )
    .await
    {
        return turn::failed_turn(error.to_string(), None);
    }
    let turn_id = request.turn_id.as_str();
    if cancel.is_cancelled() {
        return TurnOutcome::Interrupted;
    }
    let Some(controller) = request.controller.clone() else {
        return turn::failed_turn(
            "Fabro session turn has no controller journal".to_owned(),
            None,
        );
    };
    let handle = match dispatch_fabro_turn(
        &runtime,
        &registry,
        &storage,
        &request.scope.org_id,
        &request.scope.user_id,
        &request.scope.project_id,
        request.run_id.clone(),
        request.session_id.as_str(),
        turn_id,
        &request.input,
        controller,
    )
    .await
    {
        Ok(handle) => handle,
        Err(error) => return turn::failed_turn(error.to_string(), None),
    };
    let scope = request.scope;
    let event_turn_id = turn_id.to_owned();
    turn::drive_controller_turn(
        handle,
        events,
        cancel,
        runtime,
        storage,
        scope,
        event_turn_id,
        request.controller,
    )
    .await
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use serde_json::Value;

    use super::run_controller_turn;
    use crate::units::fabro::sessions::{
        Scope, SessionEvent, TurnEventSink, TurnOutcome, TurnRequest, Ulid,
    };
    use crate::units::factory_scarlett_api_agent_controller::{
        ControllerTurnRuntime, test_support,
    };

    fn recording_sink() -> (TurnEventSink, Arc<Mutex<Vec<(String, Value)>>>) {
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let output = recorded.clone();
        let sink: TurnEventSink = Arc::new(
            move |name: &'static str, properties: Value, _controller_seq| {
                let output = output.clone();
                Box::pin(async move {
                    output
                        .lock()
                        .map_err(|_| "sink poisoned".to_owned())?
                        .push((name.to_owned(), properties.clone()));
                    Ok(SessionEvent {
                        seq: 1,
                        session_id: Ulid::new(),
                        run_id: Ulid::new(),
                        ts: jiff::Timestamp::UNIX_EPOCH,
                        event: name.to_owned(),
                        properties,
                    })
                })
            },
        );
        (sink, recorded)
    }

    #[tokio::test]
    async fn aborted_before_dispatch_does_not_touch_the_controller() {
        let runtime = Arc::new(ControllerTurnRuntime::from_env(
            sqlx::PgPool::connect_lazy("postgres://factory@127.0.0.1:1/scarlett_test")
                .expect("lazy pool"),
            Arc::new(scarlett_runtime::live_sessions::live_runs::LiveRunRegistry::default()),
            None,
            None,
        ));
        let storage = test_support::storage_at("postgres://factory@127.0.0.1:1/scarlett_test");
        let registry = Arc::new(test_support::registry());
        let cancel = tokio_util::sync::CancellationToken::new();
        cancel.cancel();
        let (sink, recorded) = recording_sink();
        let request = TurnRequest {
            scope: Scope::new("org", "project"),
            run_id: Ulid::new(),
            session_id: Ulid::new(),
            turn_id: Ulid::new(),
            input: "hello".to_owned(),
            model: Some("model-1".to_owned()),
            provider: Some("provider-1".to_owned()),
            controller: None,
        };
        let result = run_controller_turn(request, sink, cancel, registry, runtime, storage).await;
        assert!(matches!(result, TurnOutcome::Interrupted));
        assert!(recorded.lock().expect("recorded").is_empty());
    }
}
