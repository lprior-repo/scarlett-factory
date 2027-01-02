use std::collections::HashSet;
use std::sync::Arc;

use axum::Router;
use axum::extract::Request;
use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::fb14_catalog::registry_catalog;
use super::fb14_credentials::StorageCredentials;
use super::fb14_llm::HttpLlm;
use super::model::{ModelCatalog, ModelOffering};
use super::models::{Caller, CompletionRequest, CredentialStore, LlmPort};
use super::router as session_router;
use super::sessions::{
    AccessControl, AccessKind, ApiError, ModelDirectory, PgSessionStore, RunDirectory, Scope,
    SessionService, StoreError, TurnEngine, TurnEventSink, TurnFailure, TurnOutcome, TurnRequest,
    TurnRunFuture, TurnRuntimes, Ulid,
};
use crate::api::parity::principal::ApiPrincipal;
use crate::api::{ProjectReads, factory_projects, factory_request_auth};

pub(super) fn router(projects: ProjectReads) -> Router {
    let pool = projects.pool.clone();
    let shared = Arc::new(projects);
    let catalog = registry_catalog();
    let credentials = Arc::new(StorageCredentials::new(
        Arc::clone(&shared),
        Arc::clone(&catalog),
    ));
    let llm = Arc::new(HttpLlm::new(Arc::clone(&shared), Arc::clone(&catalog)));
    let models = Arc::new(SqlCatalog {
        pool: pool.clone(),
        catalog: Arc::clone(&catalog),
        credentials: Arc::clone(&credentials),
    });
    let service = SessionService {
        store: PgSessionStore::new(pool.clone()),
        runs: Arc::new(SqlRuns { pool: pool.clone() }),
        models,
        runtimes: Arc::new(TurnRuntimes::new()),
        engine: Arc::new(CompletionTurnEngine { llm }),
    };
    session_router(service, Arc::new(SqlAccess { pool }))
}

struct SqlAccess {
    pool: PgPool,
}

#[async_trait::async_trait]
impl AccessControl for SqlAccess {
    async fn authorize(&self, request: &Request, kind: AccessKind) -> Result<Scope, ApiError> {
        let auth = factory_request_auth::resolve_request_auth(request)
            .map_err(|_| ApiError::new(StatusCode::UNAUTHORIZED, "Authentication required."))?;
        let project = request
            .headers()
            .get("x-scarlett-project")
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| ApiError::bad_request("x-scarlett-project header is required"))?;
        let project_id = uuid::Uuid::parse_str(project)
            .map_err(|_| ApiError::not_found("Project not found."))?;
        if let Some(principal) = request.extensions().get::<ApiPrincipal>() {
            authorize_principal(principal, project_id, kind)
                .map_err(|error| ApiError::new(error.status(), error.to_string()))?;
        }
        let found = factory_projects::get(&self.pool, &auth.org_id, project)
            .await
            .map_err(|error| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
            .is_some();
        if !found {
            return Err(ApiError::not_found("Project not found."));
        }
        Ok(Scope::for_user(auth.org_id, project, auth.user_id))
    }
}

fn authorize_principal(
    principal: &ApiPrincipal,
    project_id: uuid::Uuid,
    kind: AccessKind,
) -> Result<(), crate::api::parity::error::ApiError> {
    if !principal.allows_project(project_id) {
        return Err(crate::api::parity::error::ApiError::not_found(
            "Project not found.",
        ));
    }
    if kind == AccessKind::RunManagement {
        principal.require_user()?;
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
        scarlett_runtime::api_runs::run_exists(
            &self.pool,
            &run_scope,
            scarlett_runtime::api_runs::ulid_to_uuid(run),
        )
        .await
        .map_err(|error| StoreError::Persistence(error.to_string()))
    }
}

struct SqlCatalog {
    pool: PgPool,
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
        let eligible = configured
            .iter()
            .filter(|credential| credential.issue.is_none())
            .map(|credential| credential.provider.clone())
            .collect::<HashSet<_>>();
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

struct CompletionTurnEngine {
    llm: Arc<HttpLlm>,
}

impl TurnEngine for CompletionTurnEngine {
    fn run(
        &self,
        request: TurnRequest,
        events: TurnEventSink,
        cancel: tokio_util::sync::CancellationToken,
    ) -> TurnRunFuture {
        let llm = Arc::clone(&self.llm);
        Box::pin(async move {
            tokio::select! {
                () = cancel.cancelled() => return TurnOutcome::Interrupted,
                outcome = execute(&llm, &request, &events) => outcome,
            }
        })
    }
}

async fn execute(llm: &Arc<HttpLlm>, request: &TurnRequest, events: &TurnEventSink) -> TurnOutcome {
    let provider = request.provider.clone().unwrap_or_default();
    let model = request.model.clone().unwrap_or_default();
    let document = json!({
        "messages": [{"role": "user", "content": [{"type": "text", "text": request.input}]}],
        "model": model,
        "provider": provider,
        "stream": false,
        "tools": [],
        "stop_sequences": [],
        "metadata": {},
        "provider_options": {}
    });
    let completion = llm
        .complete(CompletionRequest {
            caller: Caller {
                org_id: request.scope.org_id.to_string(),
                user_id: request.scope.user_id.to_string(),
                project_id: request.scope.project_id.to_string(),
            },
            provider,
            model,
            document,
            structured_schema: None,
        })
        .await;
    match completion {
        Ok(completion) => {
            let content = completion
                .response
                .get("content")
                .cloned()
                .unwrap_or(Value::Null);
            if let Err(error) = events(
                "run.session.assistant_message",
                json!({"turn_id": request.turn_id, "content": content}),
            )
            .await
            {
                return failed("agent_error", error, false);
            }
            let output = completion
                .response
                .get("content")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("");
            TurnOutcome::Succeeded {
                output: (!output.is_empty()).then_some(output),
            }
        }
        Err(error) => failed(
            if error.kind == "model_selection" || error.kind == "credentials" {
                "model_unavailable"
            } else {
                "provider_error"
            },
            error.message,
            error.kind == "timeout" || error.kind == "network",
        ),
    }
}

fn failed(code: &'static str, error: String, retryable: bool) -> TurnOutcome {
    TurnOutcome::Failed(TurnFailure {
        error,
        output: None,
        code,
        retryable,
    })
}
