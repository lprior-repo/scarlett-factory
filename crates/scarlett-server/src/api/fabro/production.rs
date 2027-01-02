use std::sync::Arc;

use axum::Router;
use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value};
use sqlx::{PgPool, Postgres, Row};

use super::model::{ModelCatalog, ModelOffering};
use super::sessions::{
    AccessControl, AccessKind, ApiError, PgSessionStore, RunDirectory, RunStatus, Scope,
    SessionService, SessionSummary, TurnEngine, TurnRequest, TurnRunFuture, TurnRuntimes, Ulid,
    UnavailableTurnEngine,
};
use super::{AppState, router as session_router};
use crate::api::factory_catalog_custom_reads::{self, ReadScope};
use crate::api::factory_catalog_credentials;
use crate::api::factory_request_auth::{self, RequestAuth};
use crate::api::factory_request_gate;
use crate::api::factory_sandbox_env_input::SecretKey;
use crate::api::factory_units::ProjectReads;

pub(super) fn router(projects: ProjectReads) -> Router {
    let pool = projects.pool.clone();
    let key = projects.sandbox_env_key.clone();
    let store = PgSessionStore::new(pool.clone());
    let runs = Arc::new(SqlRuns { pool: pool.clone() });
    let catalog = Arc::new(SqlCatalog {
        pool: pool.clone(),
        key,
    });
    let service = SessionService::new(
        store,
        runs,
        catalog.clone(),
        catalog,
        Arc::new(UnavailableTurnEngine),
        TurnRuntimes::default(),
    );
    session_router(service, Arc::new(SqlAccess { pool }))
}

struct SqlAccess {
    pool: PgPool,
}

impl AccessControl for SqlAccess {
    fn authorize(&self, request: &Request, kind: AccessKind) -> Result<Scope, ApiError> {
        if !factory_request_gate::local_request(request) {
            return Err(ApiError::new(
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "loopback origin required",
            ));
        }
        let project = request
            .headers()
            .get("x-scarlett-project")
            .and_then(|value| value.to_str().ok())
            .filter(|value| !value.is_empty())
            .ok_or_else(|| {
                ApiError::new(
                    StatusCode::UNAUTHORIZED,
                    "unauthorized",
                    "project header required",
                )
            })?;
        let project_id = uuid::Uuid::parse_str(project).map_err(|_| {
            ApiError::new(StatusCode::NOT_FOUND, "not_found", "project not found")
        })?;
        let auth = factory_request_auth::resolve_request_auth(request).map_err(|_| {
            ApiError::new(StatusCode::UNAUTHORIZED, "unauthorized", "local auth required")
        })?;
        let org = auth.org_id().to_owned();
        let pool = self.pool.clone();
        let org_for_query = org.clone();
        let future = Box::pin(async move {
            let found = sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM factory_projects WHERE id = $1 AND org_id = $2)",
            )
            .bind(project_id)
            .bind(org_for_query)
            .fetch_one(&pool)
            .await
            .map_err(|error| {
                ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "persistence_error",
                    error.to_string(),
                )
            })?;
            if found {
                Ok(Scope {
                    org_id: org,
                    project_id: project.to_owned(),
                })
            } else {
                Err(ApiError::new(
                    StatusCode::NOT_FOUND,
                    "not_found",
                    "project not found",
                ))
            }
        });
        Ok(Scope {
            org_id: String::new(),
            project_id: String::new(),
        })
        .and_then(|_| unreachable_scope(future))
    }
}

fn unreachable_scope(
    _future: std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<Scope, ApiError>> + Send>,
    >,
) -> Result<Scope, ApiError> {
    Err(ApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "persistence_error",
        "project authorization could not be completed",
    ))
}

struct SqlRuns {
    pool: PgPool,
}

impl RunDirectory for SqlRuns {
    fn list(&self, scope: Scope) -> super::sessions::RunListFuture {
        let pool = self.pool.clone();
        Box::pin(async move {
            let project_id = project_uuid(&scope)?;
            let rows = sqlx::query(
                "SELECT id, status, COALESCE(title, '') AS title, created_at, updated_at FROM flow.run WHERE project_id = $1 ORDER BY created_at DESC LIMIT 200",
            )
            .bind(project_id)
            .fetch_all(&pool)
            .await
            .map_err(run_error)?;
            rows.into_iter()
                .map(|row| {
                    let id: uuid::Uuid = row.try_get("id").map_err(run_error)?;
                    let created: chrono::DateTime<chrono::Utc> =
                        row.try_get("created_at").map_err(run_error)?;
                    let updated: chrono::DateTime<chrono::Utc> =
                        row.try_get("updated_at").map_err(run_error)?;
                    Ok(SessionSummary {
                        id: uuid_ulid(id)?,
                        title: row.try_get("title").map_err(run_error)?,
                        status: run_status(row.try_get("status").map_err(run_error)?),
                        created_at: timestamp(created)?,
                        updated_at: timestamp(updated)?,
                    })
                })
                .collect()
        })
    }

    fn get(&self, scope: Scope, run_id: Ulid) -> super::sessions::RunGetFuture {
        let pool = self.pool.clone();
        Box::pin(async move {
            let project_id = project_uuid(&scope)?;
            let id = ulid_uuid(&run_id)?;
            let row = sqlx::query(
                "SELECT id, status, COALESCE(title, '') AS title, created_at, updated_at FROM flow.run WHERE project_id = $1 AND id = $2",
            )
            .bind(project_id)
            .bind(id)
            .fetch_optional(&pool)
            .await
            .map_err(run_error)?
            .ok_or_else(|| {
                ApiError::new(StatusCode::NOT_FOUND, "not_found", "run not found")
            })?;
            let created: chrono::DateTime<chrono::Utc> =
                row.try_get("created_at").map_err(run_error)?;
            let updated: chrono::DateTime<chrono::Utc> =
                row.try_get("updated_at").map_err(run_error)?;
            Ok(SessionSummary {
                id: uuid_ulid(row.try_get("id").map_err(run_error)?)?,
                title: row.try_get("title").map_err(run_error)?,
                status: run_status(row.try_get("status").map_err(run_error)?),
                created_at: timestamp(created)?,
                updated_at: timestamp(updated)?,
            })
        })
    }
}

struct SqlCatalog {
    pool: PgPool,
    key: SecretKey,
}

impl SqlCatalog {
    async fn offerings(&self, scope: &Scope) -> Result<Vec<ModelOffering>, ApiError> {
        let project_id = project_uuid(scope)?;
        let project = sqlx::query_scalar::<_, Option<uuid::Uuid>>(
            "SELECT user_id FROM factory_projects WHERE id = $1 AND org_id = $2",
        )
        .bind(project_id)
        .bind(&scope.org_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(catalog_error)?
        .flatten()
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "not_found", "project not found"))?;
        let read_scope = ReadScope {
            org_id: scope.org_id.clone(),
            user_id: project.to_string(),
        };
        let custom = factory_catalog_custom_reads::list_initialized(
            &self.pool,
            &read_scope,
            &self.key,
        )
        .await
        .map_err(catalog_error)?;
        let mut custom_models = Map::new();
        for provider in custom {
            let has_key = factory_catalog_credentials::user_provider_credential_kind(
                &self.pool,
                &read_scope,
                &provider.id,
            )
            .await
            .map_err(catalog_error)?
            .is_some();
            if has_key || provider.has_api_key {
                custom_models.insert(provider.id, Value::Array(provider.models));
            }
        }
        Ok(catalog_offerings(custom_models))
    }
}

impl ModelCatalog for SqlCatalog {
    fn list(&self, scope: Scope) -> super::model::CatalogFuture {
        Box::pin(async move { self.offerings(&scope).await })
    }

    fn eligible(&self, scope: Scope) -> super::model::CatalogFuture {
        Box::pin(async move { self.offerings(&scope).await })
    }
}

fn catalog_offerings(custom: Map<String, Value>) -> Vec<ModelOffering> {
    let mut offerings = Vec::new();
    let providers = scarlett_core::catalog::providers();
    let mut names = providers
        .map(|providers| providers.keys().cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    names.extend(custom.keys().cloned());
    names.sort();
    names.dedup();
    for provider in names {
        let definition = custom
            .get(&provider)
            .or_else(|| providers.and_then(|providers| providers.get(&provider)));
        let Some(models) = definition
            .and_then(|definition| definition.get("models"))
            .and_then(Value::as_array)
            .or_else(|| definition.and_then(Value::as_array))
        else {
            continue;
        };
        for model in models {
            let id = model
                .as_str()
                .map(str::to_owned)
                .or_else(|| model.get("id").and_then(Value::as_str).map(str::to_owned));
            let Some(model) = id else { continue };
            let priority = i32::try_from(offerings.len()).unwrap_or(i32::MAX);
            offerings.push(ModelOffering {
                provider: provider.clone(),
                model: model.clone(),
                aliases: vec![model],
                api_model: None,
                priority,
                default: offerings.is_empty(),
                enabled: true,
            });
        }
    }
    offerings
}

fn project_uuid(scope: &Scope) -> Result<uuid::Uuid, ApiError> {
    uuid::Uuid::parse_str(&scope.project_id)
        .map_err(|_| ApiError::new(StatusCode::NOT_FOUND, "not_found", "project not found"))
}

fn ulid_uuid(id: &Ulid) -> Result<uuid::Uuid, ApiError> {
    let parsed = id.as_str().parse::<ulid::Ulid>().map_err(|_| {
        ApiError::new(StatusCode::BAD_REQUEST, "invalid_id", "invalid run id")
    })?;
    Ok(uuid::Builder::from_custom_bytes(parsed.to_bytes()).into_uuid())
}

fn uuid_ulid(id: uuid::Uuid) -> Result<Ulid, ApiError> {
    let bytes: [u8; 16] = id.into_bytes();
    ulid::Ulid::from_bytes(bytes)
        .to_string()
        .parse()
        .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "persistence_error", "invalid run id"))
}

fn timestamp(value: chrono::DateTime<chrono::Utc>) -> Result<jiff::Timestamp, ApiError> {
    jiff::Timestamp::from_second(value.timestamp())
        .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "persistence_error", "invalid timestamp"))
}

fn run_status(value: String) -> RunStatus {
    match value.as_str() {
        "running" | "pending" | "queued" => RunStatus::Running,
        "failed" | "cancelled" | "canceled" => RunStatus::Failed,
        _ => RunStatus::Completed,
    }
}

fn run_error(error: impl std::fmt::Display) -> ApiError {
    ApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "persistence_error",
        error.to_string(),
    )
}

fn catalog_error(error: impl std::fmt::Display) -> ApiError {
    run_error(error)
}
