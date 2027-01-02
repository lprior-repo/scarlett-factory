use std::sync::Arc;

use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};
use jiff::Timestamp;
use serde::Serialize;
use sqlx::PgPool;

use super::{
    ConfigurationError, ConfigurationId, ConfigurationKind, ConfigurationRevision,
    ConfigurationService, EnvironmentCreateRequest, EnvironmentDraft, EnvironmentSettings,
    McpServerDraft, McpServerReplace, PgConfigurationStore, Scope, SettingsHostProcessPolicy,
};
use crate::units::parity::{ApiError, ApiPrincipal};

#[derive(Clone)]
pub struct ConfigurationHttp {
    service: Arc<ConfigurationService>,
}

#[derive(Debug)]
pub struct RouteError(ApiError);

impl From<ConfigurationError> for RouteError {
    fn from(error: ConfigurationError) -> Self {
        let api_error = match error {
            ConfigurationError::InvalidId { .. } | ConfigurationError::InvalidRevision => {
                ApiError::bad_request(error.to_string())
            }
            ConfigurationError::Validation(_) => {
                ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, error.to_string())
            }
            ConfigurationError::NotFound { .. } => ApiError::not_found(error.to_string()),
            ConfigurationError::AlreadyExists { .. }
            | ConfigurationError::StaleRevision { .. }
            | ConfigurationError::Reserved(_) => {
                ApiError::new(StatusCode::CONFLICT, error.to_string())
            }
            ConfigurationError::EnvironmentInUse(_) => ApiError::with_code(
                StatusCode::CONFLICT,
                error.to_string(),
                "environment_in_use",
            ),
            ConfigurationError::Store(_) => {
                ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
            }
        };
        Self(api_error)
    }
}

impl From<ApiError> for RouteError {
    fn from(error: ApiError) -> Self {
        Self(error)
    }
}

impl IntoResponse for RouteError {
    fn into_response(self) -> Response {
        // The outer F2 request-id layer adds the id to this Fabro body and header.
        self.0.encode_fabro(None)
    }
}

impl ConfigurationHttp {
    fn new(service: ConfigurationService) -> Self {
        Self {
            service: Arc::new(service),
        }
    }

    fn routes(self, pool: PgPool) -> Router {
        Router::new()
            .route("/api/v1/mcp-servers", get(list_mcp).post(create_mcp))
            .route(
                "/api/v1/mcp-servers/{id}",
                get(get_mcp).put(replace_mcp).delete(delete_mcp),
            )
            .route(
                "/api/v1/environments",
                get(list_environments).post(create_environment),
            )
            .route(
                "/api/v1/environments/{id}",
                get(get_environment)
                    .put(replace_environment)
                    .delete(delete_environment),
            )
            .with_state(self)
            .layer(middleware::from_fn_with_state(pool, authorize))
            .layer(middleware::from_fn(crate::units::parity::request_id::layer))
    }
}

pub fn router(pool: PgPool) -> Router {
    let store = Arc::new(PgConfigurationStore::new(pool.clone()));
    let service = ConfigurationService::new(
        store.clone(),
        store,
        Arc::new(SettingsHostProcessPolicy::from_environment()),
    );
    ConfigurationHttp::new(service).routes(pool)
}

async fn authorize(State(pool): State<PgPool>, mut request: Request, next: Next) -> Response {
    let authorized = async {
        let principal = match request.extensions().get::<ApiPrincipal>().cloned() {
            Some(principal) => principal,
            None => ApiPrincipal::resolve(&pool, &request, Timestamp::now()).await?,
        };
        principal.require_user()?;
        let scope = match request.extensions().get::<Scope>().cloned() {
            Some(scope) => scope,
            None => Scope::from_headers(&pool, &principal, request.headers()).await?,
        };
        request.extensions_mut().insert(principal);
        request.extensions_mut().insert(scope);
        Ok::<(), ApiError>(())
    }
    .await;

    match authorized {
        Ok(()) => next.run(request).await,
        Err(error) => error.encode_fabro(None),
    }
}

#[derive(Serialize)]
struct ListResponse<T> {
    data: Vec<T>,
    meta: ListMeta,
}

#[derive(Serialize)]
struct ListMeta {
    total: usize,
}

impl<T: Serialize> ListResponse<T> {
    fn new(data: Vec<T>) -> Self {
        let total = data.len();
        Self {
            data,
            meta: ListMeta { total },
        }
    }
}

fn etag_response<T: Serialize>(
    status: StatusCode,
    revision: &ConfigurationRevision,
    body: &T,
) -> Response {
    let etag = HeaderValue::from_str(&format!("\"{revision}\""))
        .expect("configuration revisions are valid ETag values");
    let mut response = (status, Json(body)).into_response();
    response.headers_mut().insert(header::ETAG, etag);
    response
}

fn required_revision(
    headers: &HeaderMap,
    resource: &str,
    id: &str,
) -> Result<ConfigurationRevision, RouteError> {
    let value = headers
        .get(header::IF_MATCH)
        .ok_or_else(|| {
            ApiError::new(
                StatusCode::PRECONDITION_REQUIRED,
                format!("If-Match header is required for {resource}: {id}"),
            )
        })?
        .to_str()
        .map_err(|_| ApiError::bad_request("If-Match header must be visible ASCII"))?;
    let value = value.trim();
    let value = value
        .strip_prefix('"')
        .and_then(|unquoted| unquoted.strip_suffix('"'))
        .unwrap_or(value);
    value.parse().map_err(|error: ConfigurationError| {
        ApiError::bad_request(format!("invalid If-Match {resource} revision: {error}")).into()
    })
}

fn invalid_id(kind: ConfigurationKind, value: &str) -> RouteError {
    ApiError::bad_request(format!(
        "invalid {} id: {value} must match [a-z0-9][a-z0-9-]{{0,62}}",
        kind.noun(),
    ))
    .into()
}

fn json_error(rejection: axum::extract::rejection::JsonRejection) -> RouteError {
    ApiError::bad_request(rejection.body_text()).into()
}

async fn list_mcp(
    State(http): State<ConfigurationHttp>,
    Extension(scope): Extension<Scope>,
) -> Result<Response, RouteError> {
    let data = http.service.list_mcp(scope).await?;
    Ok((StatusCode::OK, Json(ListResponse::new(data))).into_response())
}

async fn create_mcp(
    State(http): State<ConfigurationHttp>,
    Extension(scope): Extension<Scope>,
    payload: Result<Json<McpServerDraft>, axum::extract::rejection::JsonRejection>,
) -> Result<Response, RouteError> {
    let Json(draft) = payload.map_err(json_error)?;
    ConfigurationId::new(ConfigurationKind::McpServer, draft.id.clone())
        .map_err(|_| invalid_id(ConfigurationKind::McpServer, &draft.id))?;
    let view = http.service.create_mcp(scope, draft).await?;
    Ok(etag_response(StatusCode::CREATED, &view.revision, &view))
}

async fn get_mcp(
    State(http): State<ConfigurationHttp>,
    Extension(scope): Extension<Scope>,
    Path(id): Path<String>,
) -> Result<Response, RouteError> {
    let view = http.service.get_mcp(scope, &id).await?;
    Ok(etag_response(StatusCode::OK, &view.revision, &view))
}

async fn replace_mcp(
    State(http): State<ConfigurationHttp>,
    Extension(scope): Extension<Scope>,
    headers: HeaderMap,
    Path(id): Path<String>,
    payload: Result<Json<McpServerReplace>, axum::extract::rejection::JsonRejection>,
) -> Result<Response, RouteError> {
    let expected = required_revision(&headers, "mcp server", &id)?;
    let Json(replacement) = payload.map_err(json_error)?;
    let view = http
        .service
        .replace_mcp(scope, &id, expected, replacement)
        .await?;
    Ok(etag_response(StatusCode::OK, &view.revision, &view))
}

async fn delete_mcp(
    State(http): State<ConfigurationHttp>,
    Extension(scope): Extension<Scope>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, RouteError> {
    let expected = required_revision(&headers, "mcp server", &id)?;
    http.service.delete_mcp(scope, &id, expected).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

async fn list_environments(
    State(http): State<ConfigurationHttp>,
    Extension(scope): Extension<Scope>,
) -> Result<Response, RouteError> {
    let data = http.service.list_environments(scope).await?;
    Ok((StatusCode::OK, Json(ListResponse::new(data))).into_response())
}

async fn create_environment(
    State(http): State<ConfigurationHttp>,
    Extension(scope): Extension<Scope>,
    payload: Result<Json<EnvironmentCreateRequest>, axum::extract::rejection::JsonRejection>,
) -> Result<Response, RouteError> {
    let Json(request) = payload.map_err(json_error)?;
    let id = ConfigurationId::new(ConfigurationKind::Environment, request.id.clone())
        .map_err(|_| invalid_id(ConfigurationKind::Environment, &request.id))?;
    if id.as_str() == "local" {
        return Err(ConfigurationError::Reserved(id).into());
    }
    let draft = EnvironmentDraft {
        settings: request.settings(),
        id: request.id,
    };
    let environment = http.service.create_environment(scope, draft).await?;
    Ok((StatusCode::CREATED, Json(environment)).into_response())
}

async fn get_environment(
    State(http): State<ConfigurationHttp>,
    Extension(scope): Extension<Scope>,
    Path(id): Path<String>,
) -> Result<Response, RouteError> {
    let environment = http.service.get_environment(scope, &id).await?;
    Ok(etag_response(
        StatusCode::OK,
        &environment.revision,
        &environment,
    ))
}

async fn replace_environment(
    State(http): State<ConfigurationHttp>,
    Extension(scope): Extension<Scope>,
    headers: HeaderMap,
    Path(id): Path<String>,
    payload: Result<Json<EnvironmentSettings>, axum::extract::rejection::JsonRejection>,
) -> Result<Response, RouteError> {
    let expected = required_revision(&headers, "environment", &id)?;
    let Json(settings) = payload.map_err(json_error)?;
    let environment = http
        .service
        .replace_environment(scope, &id, expected, settings)
        .await?;
    Ok(etag_response(
        StatusCode::OK,
        &environment.revision,
        &environment,
    ))
}

async fn delete_environment(
    State(http): State<ConfigurationHttp>,
    Extension(scope): Extension<Scope>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, RouteError> {
    let expected = required_revision(&headers, "environment", &id)?;
    http.service
        .delete_environment(scope, &id, expected)
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}
