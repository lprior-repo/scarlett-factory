use std::sync::Arc;

use axum::extract::DefaultBodyLimit;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};
use serde::Serialize;
use serde_json::json;
use sqlx::{PgPool, Row};

use super::{
    ConfigurationError, ConfigurationId, ConfigurationKind, ConfigurationRevision,
    ConfigurationService, EnvironmentCreateRequest, EnvironmentSettings, McpServerDraft,
    McpServerReplace, PgConfigurationStore, Scope, SettingsHostProcessPolicy,
};
use crate::units::factory_request_auth::resolve_request_auth;

const BODY_LIMIT: usize = 4_718_592;
const PROJECT_HEADER: &str = "x-scarlett-project";

#[derive(Clone)]
pub struct ConfigurationHttp {
    service: Arc<ConfigurationService>,
}

#[derive(Clone, Copy)]
struct RequestId(uuid::Uuid);

#[derive(Debug)]
pub struct RouteError {
    status: StatusCode,
    detail: String,
    code: Option<&'static str>,
}

impl RouteError {
    fn new(status: StatusCode, detail: impl Into<String>) -> Self {
        Self {
            status,
            detail: detail.into(),
            code: None,
        }
    }

    fn with_code(status: StatusCode, detail: impl Into<String>, code: &'static str) -> Self {
        Self {
            status,
            detail: detail.into(),
            code: Some(code),
        }
    }

    fn bad_request(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, detail)
    }

    fn not_found(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, detail)
    }

    fn internal(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, detail)
    }
}

impl From<ConfigurationError> for RouteError {
    fn from(error: ConfigurationError) -> Self {
        match error {
            ConfigurationError::InvalidId { .. } | ConfigurationError::InvalidRevision => {
                Self::bad_request(error.to_string())
            }
            ConfigurationError::Validation(_) => {
                Self::new(StatusCode::UNPROCESSABLE_ENTITY, error.to_string())
            }
            ConfigurationError::NotFound { .. } => Self::not_found(error.to_string()),
            ConfigurationError::AlreadyExists { .. }
            | ConfigurationError::StaleRevision { .. }
            | ConfigurationError::Reserved(_) => Self::new(StatusCode::CONFLICT, error.to_string()),
            ConfigurationError::EnvironmentInUse(_) => Self::with_code(
                StatusCode::CONFLICT,
                error.to_string(),
                "environment_in_use",
            ),
            ConfigurationError::Store(_) => Self::internal(error.to_string()),
        }
    }
}

impl IntoResponse for RouteError {
    fn into_response(self) -> Response {
        let request_id = RequestId(uuid::Uuid::new_v4());
        let rendered = request_id.0.to_string();
        let title = self.status.canonical_reason().unwrap_or("Unknown");
        let mut error = json!({
            "status": self.status.as_u16().to_string(),
            "title": title,
            "detail": self.detail,
            "request_id": rendered,
        });
        if let Some(code) = self.code
            && let Some(object) = error.as_object_mut()
        {
            object.insert("code".to_owned(), json!(code));
        }
        let body = json!({"errors": [error], "request_id": rendered});
        let mut response = (self.status, Json(body)).into_response();
        response.extensions_mut().insert(request_id);
        response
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
            .layer(DefaultBodyLimit::max(BODY_LIMIT))
            .with_state(self)
            .layer(middleware::from_fn_with_state(pool, authorize))
            .layer(middleware::from_fn(request_id))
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

async fn request_id(mut request: Request, next: Next) -> Response {
    let id = RequestId(uuid::Uuid::new_v4());
    request.extensions_mut().insert(id);
    let mut response = next.run(request).await;
    let id = response
        .extensions()
        .get::<RequestId>()
        .copied()
        .unwrap_or(id);
    if let Ok(value) = HeaderValue::from_str(&id.0.to_string()) {
        response.headers_mut().insert("x-request-id", value);
    }
    response
}

async fn authorize(State(pool): State<PgPool>, mut request: Request, next: Next) -> Response {
    let auth = match resolve_request_auth(&request) {
        Ok(auth) => auth,
        Err(_) => {
            return RouteError::new(StatusCode::UNAUTHORIZED, "Authentication required.")
                .into_response();
        }
    };
    let principal = request
        .extensions()
        .get::<crate::parity::principal::ApiPrincipal>()
        .cloned();
    let scope =
        match project_scope(&pool, principal.as_ref(), &auth.org_id, request.headers()).await {
            Ok(scope) => scope,
            Err(error) => return error.into_response(),
        };
    request.extensions_mut().insert(scope);
    next.run(request).await
}

async fn project_scope(
    pool: &PgPool,
    principal: Option<&crate::parity::principal::ApiPrincipal>,
    org_id: &str,
    headers: &HeaderMap,
) -> Result<Scope, RouteError> {
    let mut values = headers.get_all(PROJECT_HEADER).iter();
    let requested = values.next();
    if values.next().is_some() {
        return Err(RouteError::bad_request(
            "X-Scarlett-Project must be supplied exactly once",
        ));
    }
    let project_id = match requested {
        Some(value) => {
            let value = value
                .to_str()
                .map_err(|_| RouteError::not_found("project not found"))?;
            let project_id = uuid::Uuid::parse_str(value)
                .map_err(|_| RouteError::not_found(format!("project not found: {value}")))?;
            if principal.is_some_and(|principal| !principal.allows_project(project_id)) {
                return Err(RouteError::not_found(format!("project not found: {value}")));
            }
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE org_id = $1 AND id = $2::uuid)",
            )
            .bind(org_id)
            .bind(project_id.to_string())
            .fetch_one(pool)
            .await
            .map_err(|_| RouteError::internal("project store operation failed"))?;
            if !exists {
                return Err(RouteError::not_found(format!("project not found: {value}")));
            }
            project_id
        }
        None => {
            let rows = sqlx::query(
                "SELECT id::text AS id FROM factory_projects WHERE org_id = $1 ORDER BY id LIMIT 2",
            )
            .bind(org_id)
            .fetch_all(pool)
            .await
            .map_err(|_| RouteError::internal("project store operation failed"))?;
            if rows.len() != 1 {
                return Err(RouteError::bad_request("X-Scarlett-Project is required"));
            }
            let id: String = rows[0]
                .try_get("id")
                .map_err(|_| RouteError::internal("project store operation failed"))?;
            uuid::Uuid::parse_str(&id)
                .map_err(|_| RouteError::internal("project store operation failed"))?
        }
    };
    if principal.is_some_and(|principal| !principal.allows_project(project_id)) {
        return Err(RouteError::not_found(format!(
            "project not found: {project_id}"
        )));
    }
    Ok(Scope::new(org_id.to_owned(), project_id))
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
) -> Result<Response, RouteError> {
    let etag = HeaderValue::from_str(&format!("\"{revision}\""))
        .map_err(|_| RouteError::internal("failed to encode configuration revision"))?;
    let mut response = (status, Json(body)).into_response();
    response.headers_mut().insert(header::ETAG, etag);
    Ok(response)
}

fn required_revision(
    headers: &HeaderMap,
    resource: &str,
    id: &str,
) -> Result<ConfigurationRevision, RouteError> {
    let value = headers
        .get(header::IF_MATCH)
        .ok_or_else(|| {
            RouteError::new(
                StatusCode::PRECONDITION_REQUIRED,
                format!("If-Match header is required for {resource}: {id}"),
            )
        })?
        .to_str()
        .map_err(|_| RouteError::bad_request("If-Match header must be visible ASCII"))?;
    let value = value.trim();
    let value = value
        .strip_prefix('"')
        .and_then(|unquoted| unquoted.strip_suffix('"'))
        .unwrap_or(value);
    let kind = match resource {
        "mcp server" => ConfigurationKind::McpServer,
        _ => ConfigurationKind::Environment,
    };
    ConfigurationRevision::parse_for(kind, value).map_err(|error| {
        RouteError::bad_request(format!("invalid If-Match {resource} revision: {error}"))
    })
}

fn validate_path_id(kind: ConfigurationKind, value: &str) -> Result<(), RouteError> {
    ConfigurationId::new(kind, value.to_owned())
        .map_err(|error| RouteError::bad_request(error.to_string()))?;
    Ok(())
}

fn json_error(rejection: axum::extract::rejection::JsonRejection) -> RouteError {
    RouteError::bad_request(rejection.body_text())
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
    validate_path_id(ConfigurationKind::McpServer, &draft.id)?;
    let view = http.service.create_mcp(scope, draft).await?;
    etag_response(StatusCode::CREATED, &view.revision, &view)
}

async fn get_mcp(
    State(http): State<ConfigurationHttp>,
    Extension(scope): Extension<Scope>,
    Path(id): Path<String>,
) -> Result<Response, RouteError> {
    validate_path_id(ConfigurationKind::McpServer, &id)?;
    let view = http.service.get_mcp(scope, &id).await?;
    etag_response(StatusCode::OK, &view.revision, &view)
}

async fn replace_mcp(
    State(http): State<ConfigurationHttp>,
    Extension(scope): Extension<Scope>,
    headers: HeaderMap,
    Path(id): Path<String>,
    payload: Result<Json<McpServerReplace>, axum::extract::rejection::JsonRejection>,
) -> Result<Response, RouteError> {
    validate_path_id(ConfigurationKind::McpServer, &id)?;
    let expected = required_revision(&headers, "mcp server", &id)?;
    let Json(replacement) = payload.map_err(json_error)?;
    let view = http
        .service
        .replace_mcp(scope, &id, expected, replacement)
        .await?;
    etag_response(StatusCode::OK, &view.revision, &view)
}

async fn delete_mcp(
    State(http): State<ConfigurationHttp>,
    Extension(scope): Extension<Scope>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, RouteError> {
    validate_path_id(ConfigurationKind::McpServer, &id)?;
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
    validate_path_id(ConfigurationKind::Environment, &request.id)?;
    let settings = request.settings();
    let environment = http
        .service
        .create_environment(scope, &request.id, settings)
        .await?;
    Ok((StatusCode::CREATED, Json(environment)).into_response())
}

async fn get_environment(
    State(http): State<ConfigurationHttp>,
    Extension(scope): Extension<Scope>,
    Path(id): Path<String>,
) -> Result<Response, RouteError> {
    validate_path_id(ConfigurationKind::Environment, &id)?;
    let environment = http.service.get_environment(scope, &id).await?;
    etag_response(StatusCode::OK, &environment.revision, &environment)
}

async fn replace_environment(
    State(http): State<ConfigurationHttp>,
    Extension(scope): Extension<Scope>,
    headers: HeaderMap,
    Path(id): Path<String>,
    payload: Result<Json<EnvironmentSettings>, axum::extract::rejection::JsonRejection>,
) -> Result<Response, RouteError> {
    validate_path_id(ConfigurationKind::Environment, &id)?;
    let expected = required_revision(&headers, "environment", &id)?;
    let Json(settings) = payload.map_err(json_error)?;
    let environment = http
        .service
        .replace_environment(scope, &id, expected, settings)
        .await?;
    etag_response(StatusCode::OK, &environment.revision, &environment)
}

async fn delete_environment(
    State(http): State<ConfigurationHttp>,
    Extension(scope): Extension<Scope>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, RouteError> {
    validate_path_id(ConfigurationKind::Environment, &id)?;
    let expected = required_revision(&headers, "environment", &id)?;
    http.service
        .delete_environment(scope, &id, expected)
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}
