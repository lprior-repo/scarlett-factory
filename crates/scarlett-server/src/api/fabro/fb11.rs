use axum::extract::rejection::{JsonRejection, QueryRejection};
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgPool;

#[path = "fb11_admit.rs"]
mod admit;
#[path = "fb11_model.rs"]
mod model;
#[path = "fb11_store.rs"]
mod store;

use model::{Automation, AutomationDraft, AutomationId, AutomationReplace, validate_revision};
use store::{AutomationStore, RunPage, StoreError};

use super::configuration::{
    ConfigurationError, ConfigurationId, ConfigurationKind, EnvironmentStore, PgConfigurationStore,
};
use crate::units::parity::{ApiError, ProjectScope, RequestId};

const BODY_LIMIT: usize = 4_718_592;

#[derive(Clone)]
struct AutomationHttp {
    pool: PgPool,
    automations: AutomationStore,
    environments: PgConfigurationStore,
    providers: ProviderPolicy,
}

#[derive(Clone, Copy)]
struct ProviderPolicy {
    docker: ProviderSetting,
    daytona: ProviderSetting,
    daytona_credential: bool,
}

#[derive(Clone, Copy)]
struct ProviderSetting {
    configured: bool,
    enabled: bool,
}

#[derive(Debug, Deserialize)]
struct RunQuery {
    #[serde(default = "default_limit")]
    limit: i64,
    #[serde(default)]
    offset: i64,
}

#[derive(Serialize)]
struct AutomationList {
    data: Vec<Automation>,
    meta: AutomationListMeta,
}

#[derive(Serialize)]
struct AutomationListMeta {
    total: usize,
}

const fn default_limit() -> i64 {
    50
}

impl ProviderPolicy {
    fn from_environment() -> Self {
        let path = std::env::var_os("SCARLETT_FABRO_SETTINGS")
            .map(std::path::PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(|home| std::path::PathBuf::from(home).join(".fabro/settings.toml"))
            });
        let settings = path
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|source| toml::from_str::<toml::Value>(&source).ok());
        Self {
            docker: provider_setting(settings.as_ref(), "docker"),
            daytona: provider_setting(settings.as_ref(), "daytona"),
            daytona_credential: std::env::var_os("DAYTONA_API_KEY").is_some(),
        }
    }

    fn check(self, provider: &str, status: StatusCode) -> Result<(), ApiError> {
        let setting = match provider {
            "docker" => self.docker,
            "daytona" => self.daytona,
            _ => {
                return Err(ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "unsupported automation environment provider",
                ));
            }
        };
        if !setting.configured {
            return Err(ApiError::with_code(
                status,
                format!(
                    "sandbox provider \"{provider}\" is not configured; add [server.sandbox.providers.{provider}] to settings.toml"
                ),
                "automation_environment_provider_disabled",
            ));
        }
        if !setting.enabled {
            return Err(ApiError::with_code(
                status,
                format!(
                    "sandbox provider \"{provider}\" is disabled by server.sandbox.providers.{provider}.enabled"
                ),
                "automation_environment_provider_disabled",
            ));
        }
        if provider == "daytona" && !self.daytona_credential {
            return Err(ApiError::with_code(
                status,
                format!("sandbox provider `{provider}` is not ready on this server"),
                "automation_environment_provider_unavailable",
            ));
        }
        Ok(())
    }
}

fn provider_setting(settings: Option<&toml::Value>, provider: &str) -> ProviderSetting {
    let Some(value) = settings
        .and_then(|settings| settings.get("server"))
        .and_then(|server| server.get("sandbox"))
        .and_then(|sandbox| sandbox.get("providers"))
        .and_then(|providers| providers.get(provider))
    else {
        return ProviderSetting {
            configured: false,
            enabled: false,
        };
    };
    ProviderSetting {
        configured: true,
        enabled: value
            .get("enabled")
            .and_then(toml::Value::as_bool)
            .unwrap_or(true),
    }
}

pub(crate) fn router<S>(pool: PgPool) -> Router<S>
where
    S: Clone + Send + Sync + 'static,
{
    let settings = super::configuration::SettingsHostProcessPolicy::from_environment();
    let environments = PgConfigurationStore::new(pool.clone(), settings.local_provider_enabled());
    let state = AutomationHttp {
        pool: pool.clone(),
        automations: AutomationStore::new(pool.clone()),
        environments,
        providers: ProviderPolicy::from_environment(),
    };
    Router::new().nest(
        "/api/v1",
        Router::new()
            .route(
                "/automations",
                get(list_automations).post(create_automation),
            )
            .route(
                "/automations/{id}",
                get(get_automation)
                    .put(replace_automation)
                    .delete(delete_automation),
            )
            .route(
                "/automations/{id}/runs",
                get(list_automation_runs).post(create_automation_run),
            )
            .layer(DefaultBodyLimit::max(BODY_LIMIT))
            .with_state(state),
    )
}

async fn list_automations(
    Extension(scope): Extension<ProjectScope>,
    Extension(request_id): Extension<RequestId>,
    State(state): State<AutomationHttp>,
) -> Response {
    finish(
        request_id,
        async {
            let data = state
                .automations
                .list(&scope)
                .await
                .map_err(ApiError::from)?;
            let total = data.len();
            Ok(json_response(
                StatusCode::OK,
                &AutomationList {
                    data,
                    meta: AutomationListMeta { total },
                },
            ))
        }
        .await,
    )
}

async fn create_automation(
    Extension(scope): Extension<ProjectScope>,
    Extension(request_id): Extension<RequestId>,
    State(state): State<AutomationHttp>,
    payload: Result<Json<AutomationDraft>, JsonRejection>,
) -> Response {
    finish(
        request_id,
        async {
            let Json(draft) = payload.map_err(json_error)?;
            let AutomationDraft { id, replacement } = draft;
            let id = parse_id(&id)?;
            let replacement = resolve_environment(&state, &scope, replacement).await?;
            let automation = state
                .automations
                .create(&scope, id.as_str(), replacement)
                .await
                .map_err(ApiError::from)?;
            Ok(json_response(StatusCode::CREATED, &automation))
        }
        .await,
    )
}

async fn get_automation(
    Extension(scope): Extension<ProjectScope>,
    Extension(request_id): Extension<RequestId>,
    State(state): State<AutomationHttp>,
    Path(id): Path<String>,
) -> Response {
    finish(
        request_id,
        async {
            let id = parse_id(&id)?;
            let automation = state
                .automations
                .get(&scope, id.as_str())
                .await
                .map_err(ApiError::from)?;
            Ok(automation_response(StatusCode::OK, &automation))
        }
        .await,
    )
}

async fn replace_automation(
    Extension(scope): Extension<ProjectScope>,
    Extension(request_id): Extension<RequestId>,
    State(state): State<AutomationHttp>,
    Path(id): Path<String>,
    headers: HeaderMap,
    payload: Result<Json<AutomationReplace>, JsonRejection>,
) -> Response {
    finish(
        request_id,
        async {
            let id = parse_id(&id)?;
            let expected = required_revision(&headers, id.as_str())?;
            let Json(replacement) = payload.map_err(json_error)?;
            let replacement = resolve_environment(&state, &scope, replacement).await?;
            let automation = state
                .automations
                .replace(&scope, id.as_str(), &expected, replacement)
                .await
                .map_err(ApiError::from)?;
            Ok(automation_response(StatusCode::OK, &automation))
        }
        .await,
    )
}

async fn delete_automation(
    Extension(scope): Extension<ProjectScope>,
    Extension(request_id): Extension<RequestId>,
    State(state): State<AutomationHttp>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    finish(
        request_id,
        async {
            let id = parse_id(&id)?;
            let expected = required_revision(&headers, id.as_str())?;
            state
                .automations
                .delete(&scope, id.as_str(), &expected)
                .await
                .map_err(ApiError::from)?;
            Ok(StatusCode::NO_CONTENT.into_response())
        }
        .await,
    )
}

async fn list_automation_runs(
    Extension(scope): Extension<ProjectScope>,
    Extension(request_id): Extension<RequestId>,
    State(state): State<AutomationHttp>,
    Path(id): Path<String>,
    query: Result<Query<RunQuery>, QueryRejection>,
) -> Response {
    finish(
        request_id,
        async {
            let id = parse_id(&id)?;
            let Query(query) = query.map_err(|error| ApiError::bad_request(error.body_text()))?;
            let page = RunPage {
                limit: query.limit.clamp(1, 100),
                offset: query.offset.max(0),
            };
            let (data, total, has_more) = state
                .automations
                .list_runs(&scope, id.as_str(), page)
                .await
                .map_err(ApiError::from)?;
            Ok(json_response(
                StatusCode::OK,
                &json!({"data": data, "meta": {"has_more": has_more, "total": total}}),
            ))
        }
        .await,
    )
}

async fn create_automation_run(
    Extension(scope): Extension<ProjectScope>,
    Extension(request_id): Extension<RequestId>,
    State(state): State<AutomationHttp>,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Response {
    finish(
        request_id,
        async {
            let run = admit::create_run(&state, &scope, &id, &body).await?;
            Ok(json_response(StatusCode::CREATED, &run))
        }
        .await,
    )
}

async fn resolve_environment(
    state: &AutomationHttp,
    scope: &ProjectScope,
    mut replacement: AutomationReplace,
) -> Result<AutomationReplace, ApiError> {
    let status = StatusCode::UNPROCESSABLE_ENTITY;
    let Some(value) = replacement
        .environment_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
    else {
        return Err(ApiError::with_code(
            status,
            "automation environment is required",
            "automation_environment_required",
        ));
    };
    let id = ConfigurationId::new(ConfigurationKind::Environment, value.clone()).map_err(|_| {
        ApiError::with_code(
            status,
            "automation environment id is invalid",
            "automation_environment_invalid",
        )
    })?;
    let environment =
        state
            .environments
            .get(scope.clone(), id)
            .await
            .map_err(|error| match error {
                ConfigurationError::NotFound { .. } => ApiError::with_code(
                    status,
                    format!("automation environment not found: {id}"),
                    "automation_environment_not_found",
                ),
                _ => ApiError::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "environment store operation failed",
                ),
            })?;
    if !matches!(environment.settings.provider.as_str(), "docker" | "daytona") {
        return Err(ApiError::with_code(
            status,
            format!(
                "automation environment `{id}` is incompatible; Git-backed automations require Docker or Daytona"
            ),
            "automation_environment_incompatible",
        ));
    }
    state
        .providers
        .check(&environment.settings.provider, status)?;
    replacement.environment_id = Some(value);
    Ok(replacement)
}

fn parse_id(value: &str) -> Result<AutomationId, ApiError> {
    AutomationId::new(value.to_owned())
        .map_err(|error| ApiError::bad_request(format!("invalid automation id: {error}")))
}

fn required_revision(headers: &HeaderMap, id: &str) -> Result<String, ApiError> {
    let Some(value) = headers.get(header::IF_MATCH) else {
        return Err(ApiError::new(
            StatusCode::PRECONDITION_REQUIRED,
            format!("If-Match header is required for automation: {id}"),
        ));
    };
    let value = value
        .to_str()
        .map_err(|_| ApiError::bad_request("If-Match header must be visible ASCII"))?;
    let value = value
        .trim()
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .unwrap_or(value.trim());
    validate_revision(value).map_err(|error| {
        ApiError::bad_request(format!("invalid If-Match automation revision: {error}"))
    })?;
    Ok(value.to_owned())
}

fn automation_response(status: StatusCode, automation: &Automation) -> Response {
    let mut response = json_response(status, automation);
    if let Ok(value) = HeaderValue::from_str(&format!("\"{}\"", automation.revision)) {
        response.headers_mut().insert(header::ETAG, value);
    }
    response
}

fn json_response<T: Serialize + ?Sized>(status: StatusCode, body: &T) -> Response {
    (status, Json(body)).into_response()
}

fn json_error(error: JsonRejection) -> ApiError {
    ApiError::bad_request(error.body_text())
}

fn finish(request_id: RequestId, result: Result<Response, ApiError>) -> Response {
    result.unwrap_or_else(|error| error.encode_fabro(Some(request_id)))
}

impl From<StoreError> for ApiError {
    fn from(error: StoreError) -> Self {
        match error {
            StoreError::NotFound(id) => Self::not_found(format!("automation not found: {id}")),
            StoreError::EnvironmentNotFound(id) => Self::with_code(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("automation environment not found: {id}"),
                "automation_environment_not_found",
            ),
            StoreError::AlreadyExists(id) => Self::new(
                StatusCode::CONFLICT,
                format!("automation already exists: {id}"),
            ),
            StoreError::StaleRevision(id) => Self::new(
                StatusCode::CONFLICT,
                format!("automation revision is stale: {id}"),
            ),
            StoreError::Validation(message) => Self::new(StatusCode::UNPROCESSABLE_ENTITY, message),
            StoreError::InvalidStored(_) | StoreError::Database => Self::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "automation store operation failed",
            ),
        }
    }
}

#[cfg(test)]
#[path = "fb11-tests.rs"]
mod tests;
