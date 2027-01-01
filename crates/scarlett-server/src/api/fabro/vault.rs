#![forbid(unsafe_code)]

use std::sync::Arc;

use async_trait::async_trait;
use axum::{
    Extension, Json, Router,
    extract::DefaultBodyLimit,
    http::{HeaderValue, Method, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use axum::extract::State;
use axum::body::Body;
use axum::http::request::Parts;
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use scarlett_runtime::api_vault::{
    SecretMetadata, SecretType, VaultError, VaultScope, VaultStore, Variable,
    validate_bootstrap_name, validate_oauth,
};

pub const BODY_LIMIT: usize = 4_718_592;
pub const PROJECT_HEADER: &str = "x-scarlett-project";
pub const REQUEST_ID_HEADER: &str = "x-request-id";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RouteMethod {
    Get,
    Post,
    Put,
    Delete,
}

impl RouteMethod {
    pub fn as_http(self) -> Method {
        match self {
            Self::Get => Method::GET,
            Self::Post => Method::POST,
            Self::Put => Method::PUT,
            Self::Delete => Method::DELETE,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Operation {
    pub operation_id: &'static str,
    pub method: RouteMethod,
    pub path: &'static str,
    pub public: bool,
    pub body_limit: usize,
}

pub const OPERATIONS: [Operation; 8] = [
    Operation { operation_id: "listSecrets", method: RouteMethod::Get, path: "/api/v1/secrets", public: false, body_limit: BODY_LIMIT },
    Operation { operation_id: "createSecret", method: RouteMethod::Post, path: "/api/v1/secrets", public: false, body_limit: BODY_LIMIT },
    Operation { operation_id: "deleteSecretByName", method: RouteMethod::Delete, path: "/api/v1/secrets", public: false, body_limit: BODY_LIMIT },
    Operation { operation_id: "listVariables", method: RouteMethod::Get, path: "/api/v1/variables", public: false, body_limit: BODY_LIMIT },
    Operation { operation_id: "createVariable", method: RouteMethod::Post, path: "/api/v1/variables", public: false, body_limit: BODY_LIMIT },
    Operation { operation_id: "getVariable", method: RouteMethod::Get, path: "/api/v1/variables/{name}", public: false, body_limit: BODY_LIMIT },
    Operation { operation_id: "updateVariable", method: RouteMethod::Put, path: "/api/v1/variables/{name}", public: false, body_limit: BODY_LIMIT },
    Operation { operation_id: "deleteVariable", method: RouteMethod::Delete, path: "/api/v1/variables/{name}", public: false, body_limit: BODY_LIMIT },
];

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VaultPrincipal {
    org_id: String,
    user_id: String,
    projects: Vec<String>,
    default_project_id: Option<String>,
}

impl VaultPrincipal {
    pub fn new(
        org_id: impl Into<String>,
        user_id: impl Into<String>,
        projects: Vec<String>,
        default_project_id: Option<String>,
    ) -> Self {
        Self {
            org_id: org_id.into(),
            user_id: user_id.into(),
            projects,
            default_project_id,
        }
    }

    pub fn org_id(&self) -> &str {
        &self.org_id
    }

    pub fn user_id(&self) -> &str {
        &self.user_id
    }

    pub fn projects(&self) -> &[String] {
        &self.projects
    }

    pub fn default_project_id(&self) -> Option<&str> {
        self.default_project_id.as_deref()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RequestId(Uuid);

impl RequestId {
    pub fn from_uuid(uuid: Uuid) -> Self {
        Self(uuid)
    }

    pub fn render(self) -> String {
        self.0.to_string()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HttpError {
    pub status: StatusCode,
    pub detail: String,
    pub code: Option<String>,
}

impl HttpError {
    pub fn new(status: StatusCode, detail: impl Into<String>) -> Self {
        Self {
            status,
            detail: detail.into(),
            code: None,
        }
    }

    pub fn with_code(
        status: StatusCode,
        detail: impl Into<String>,
        code: impl Into<String>,
    ) -> Self {
        Self {
            status,
            detail: detail.into(),
            code: Some(code.into()),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DaytonaCheck {
    Valid,
    Invalid(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DaytonaProbeError {
    pub message: String,
}

#[async_trait]
pub trait PrincipalPort: Send + Sync {
    async fn resolve(&self, parts: &Parts) -> Result<VaultPrincipal, HttpError>;
}

#[async_trait]
pub trait ProjectPort: Send + Sync {
    async fn resolve(
        &self,
        principal: &VaultPrincipal,
        requested: Option<&str>,
    ) -> Result<VaultScope, HttpError>;
}

pub trait ErrorPort: Send + Sync {
    fn encode(&self, error: &HttpError, request_id: RequestId) -> Response;
}

pub trait RequestIdPort: Send + Sync {
    fn generate(&self) -> RequestId;
}

#[async_trait]
pub trait DaytonaProbe: Send + Sync {
    async fn check(&self, api_key: &str) -> Result<DaytonaCheck, DaytonaProbeError>;
}

#[async_trait]
pub trait VaultStorePort: Send + Sync {
    async fn list_secrets(&self, scope: &VaultScope) -> Result<Vec<SecretMetadata>, VaultError>;
    async fn set_secret(
        &self,
        scope: &VaultScope,
        name: &str,
        value: &str,
        secret_type: SecretType,
        description: Option<&str>,
    ) -> Result<SecretMetadata, VaultError>;
    async fn remove_secret(&self, scope: &VaultScope, name: &str) -> Result<(), VaultError>;
    async fn list_variables(&self, scope: &VaultScope) -> Result<Vec<Variable>, VaultError>;
    async fn get_variable(
        &self,
        scope: &VaultScope,
        name: &str,
    ) -> Result<Option<Variable>, VaultError>;
    async fn set_variable(
        &self,
        scope: &VaultScope,
        name: &str,
        value: &str,
        description: Option<&str>,
    ) -> Result<Variable, VaultError>;
    async fn update_variable(
        &self,
        scope: &VaultScope,
        name: &str,
        value: &str,
        description: Option<&str>,
    ) -> Result<Variable, VaultError>;
    async fn remove_variable(&self, scope: &VaultScope, name: &str) -> Result<(), VaultError>;
}

#[async_trait]
impl VaultStorePort for VaultStore {
    async fn list_secrets(&self, scope: &VaultScope) -> Result<Vec<SecretMetadata>, VaultError> {
        VaultStore::list_secrets(self, scope).await
    }

    async fn set_secret(
        &self,
        scope: &VaultScope,
        name: &str,
        value: &str,
        secret_type: SecretType,
        description: Option<&str>,
    ) -> Result<SecretMetadata, VaultError> {
        VaultStore::set_secret(self, scope, name, value, secret_type, description).await
    }

    async fn remove_secret(&self, scope: &VaultScope, name: &str) -> Result<(), VaultError> {
        VaultStore::remove_secret(self, scope, name).await
    }

    async fn list_variables(&self, scope: &VaultScope) -> Result<Vec<Variable>, VaultError> {
        VaultStore::list_variables(self, scope).await
    }

    async fn get_variable(
        &self,
        scope: &VaultScope,
        name: &str,
    ) -> Result<Option<Variable>, VaultError> {
        VaultStore::get_variable(self, scope, name).await
    }

    async fn set_variable(
        &self,
        scope: &VaultScope,
        name: &str,
        value: &str,
        description: Option<&str>,
    ) -> Result<Variable, VaultError> {
        VaultStore::set_variable(self, scope, name, value, description).await
    }

    async fn update_variable(
        &self,
        scope: &VaultScope,
        name: &str,
        value: &str,
        description: Option<&str>,
    ) -> Result<Variable, VaultError> {
        VaultStore::update_variable(self, scope, name, value, description).await
    }

    async fn remove_variable(&self, scope: &VaultScope, name: &str) -> Result<(), VaultError> {
        VaultStore::remove_variable(self, scope, name).await
    }
}

#[derive(Clone)]
pub struct VaultState {
    store: Arc<dyn VaultStorePort>,
    principals: Arc<dyn PrincipalPort>,
    projects: Arc<dyn ProjectPort>,
    errors: Arc<dyn ErrorPort>,
    request_ids: Arc<dyn RequestIdPort>,
    daytona: Arc<dyn DaytonaProbe>,
}

impl VaultState {
    pub fn new(
        store: Arc<dyn VaultStorePort>,
        principals: Arc<dyn PrincipalPort>,
        projects: Arc<dyn ProjectPort>,
        errors: Arc<dyn ErrorPort>,
        request_ids: Arc<dyn RequestIdPort>,
        daytona: Arc<dyn DaytonaProbe>,
    ) -> Self {
        Self {
            store,
            principals,
            projects,
            errors,
            request_ids,
            daytona,
        }
    }

    fn error(&self, error: HttpError, request_id: RequestId) -> Response {
        self.errors.encode(&error, request_id)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct UuidRequestIds;

impl RequestIdPort for UuidRequestIds {
    fn generate(&self) -> RequestId {
        RequestId::from_uuid(Uuid::new_v4())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct FabroErrorEncoder;

impl ErrorPort for FabroErrorEncoder {
    fn encode(&self, error: &HttpError, request_id: RequestId) -> Response {
        let rendered = request_id.render();
        let mut entry = json!({
            "status": error.status.as_u16().to_string(),
            "title": error.status.canonical_reason().unwrap_or("Unknown"),
            "detail": error.detail,
            "request_id": rendered,
        });
        if let Some(code) = &error.code {
            entry["code"] = json!(code);
        }
        let body = json!({ "errors": [entry], "request_id": rendered });
        (error.status, Json(body)).into_response()
    }
}

#[derive(Clone, Debug)]
struct RequestContext {
    scope: VaultScope,
    request_id: RequestId,
}

#[derive(Debug, Deserialize)]
struct CreateSecretRequest {
    name: String,
    value: String,
    #[serde(rename = "type")]
    secret_type: SecretType,
    description: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DeleteSecretRequest {
    name: String,
}

#[derive(Debug, Deserialize)]
struct CreateVariableRequest {
    name: String,
    value: String,
    description: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UpdateVariableRequest {
    value: String,
    description: Option<String>,
}

#[derive(Clone, Copy)]
enum Resource {
    Secrets,
    Variables,
}

pub fn router(state: VaultState) -> Router {
    Router::new()
        .route("/api/v1/secrets", get(list_secrets).post(create_secret).delete(delete_secret))
        .route(
            "/api/v1/variables",
            get(list_variables).post(create_variable),
        )
        .route(
            "/api/v1/variables/{name}",
            get(get_variable).put(update_variable).delete(delete_variable),
        )
        .route_layer(middleware::from_fn_with_state(state.clone(), authenticate))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .with_state(state)
}

pub fn register_routes(router: Router, state: VaultState) -> Router {
    router.merge(router_for_state(state))
}

fn router_for_state(state: VaultState) -> Router {
    router(state)
}

async fn authenticate(
    State(state): State<VaultState>,
    request: axum::http::Request<Body>,
    next: Next,
) -> Response {
    let request_id = state.request_ids.generate();
    let (mut parts, body) = request.into_parts();
    let result = resolve_scope(&state, &parts).await;
    let scope = match result {
        Ok(scope) => scope,
        Err(error) => return with_request_id(state.error(error, request_id), request_id),
    };
    parts.extensions.insert(RequestContext { scope, request_id });
    let response = next.run(axum::http::Request::from_parts(parts, body)).await;
    with_request_id(response, request_id)
}

async fn resolve_scope(state: &VaultState, parts: &Parts) -> Result<VaultScope, HttpError> {
    let principal = state.principals.resolve(parts).await?;
    let requested = match parts.headers.get(PROJECT_HEADER) {
        Some(value) => value
            .to_str()
            .map_err(|_| HttpError::new(StatusCode::BAD_REQUEST, "Invalid project header"))?,
        None => {
            return Err(HttpError::with_code(
                StatusCode::BAD_REQUEST,
                "Select a project with X-Scarlett-Project.",
                "project_required",
            ));
        }
    };
    state.projects.resolve(&principal, Some(requested)).await
}

fn with_request_id(mut response: Response, request_id: RequestId) -> Response {
    if let Ok(value) = HeaderValue::from_str(&request_id.render()) {
        response.headers_mut().insert(REQUEST_ID_HEADER, value);
    }
    response
}

fn body_error(error: axum::extract::rejection::JsonRejection) -> HttpError {
    let status = if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
        StatusCode::PAYLOAD_TOO_LARGE
    } else {
        StatusCode::BAD_REQUEST
    };
    HttpError::new(status, "Invalid request body")
}

fn store_error(error: VaultError, resource: Resource) -> HttpError {
    match error {
        VaultError::InvalidSecretName => {
            HttpError::new(StatusCode::BAD_REQUEST, "invalid secret name")
        }
        VaultError::InvalidVariableName => {
            HttpError::new(StatusCode::BAD_REQUEST, "invalid variable name")
        }
        VaultError::BootstrapSecret(name) => HttpError::new(
            StatusCode::BAD_REQUEST,
            format!("{name} is a bootstrap secret; configure it with process env or server.env"),
        ),
        VaultError::SecretNotFound(name) => HttpError::new(
            StatusCode::NOT_FOUND,
            format!("secret not found: {name}"),
        ),
        VaultError::VariableNotFound(name) => HttpError::new(
            StatusCode::NOT_FOUND,
            format!("variable not found: {name}"),
        ),
        VaultError::Nul(field) => HttpError::new(
            StatusCode::BAD_REQUEST,
            format!("{field} contains a NUL character"),
        ),
        VaultError::InvalidOauth => {
            HttpError::new(StatusCode::BAD_REQUEST, "invalid oauth credential JSON")
        }
        VaultError::InvalidScope(field) => {
            HttpError::new(StatusCode::BAD_REQUEST, format!("invalid {field}"))
        }
        VaultError::Corrupt(_)
        | VaultError::Encryption
        | VaultError::Database(_) => {
            let detail = match resource {
                Resource::Secrets => "secret store operation failed",
                Resource::Variables => "database error",
            };
            HttpError::new(StatusCode::INTERNAL_SERVER_ERROR, detail)
        }
    }
}

fn respond<T: Serialize>(
    state: &VaultState,
    context: &RequestContext,
    result: Result<T, HttpError>,
) -> Response {
    match result {
        Ok(value) => (StatusCode::OK, Json(value)).into_response(),
        Err(error) => state.error(error, context.request_id),
    }
}

fn respond_empty(
    state: &VaultState,
    context: &RequestContext,
    result: Result<(), HttpError>,
) -> Response {
    match result {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => state.error(error, context.request_id),
    }
}

async fn list_secrets(
    State(state): State<VaultState>,
    Extension(context): Extension<RequestContext>,
) -> Response {
    let result = state
        .store
        .list_secrets(&context.scope)
        .await
        .map(|data| json!({ "data": data }))
        .map_err(|error| store_error(error, Resource::Secrets));
    respond(&state, &context, result)
}

async fn create_secret(
    State(state): State<VaultState>,
    Extension(context): Extension<RequestContext>,
    body: Result<Json<CreateSecretRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Json(input) = match body {
        Ok(body) => body,
        Err(error) => return state.error(body_error(error), context.request_id),
    };
    let result = create_secret_value(&state, &context.scope, input).await;
    respond(&state, &context, result)
}

async fn create_secret_value(
    state: &VaultState,
    scope: &VaultScope,
    input: CreateSecretRequest,
) -> Result<SecretMetadata, HttpError> {
    validate_bootstrap_name(&input.name).map_err(|error| store_error(error, Resource::Secrets))?;
    if input.secret_type == SecretType::Oauth {
        validate_oauth(&input.value).map_err(|error| store_error(error, Resource::Secrets))?;
    }
    if input.secret_type == SecretType::Token && input.name == "DAYTONA_API_KEY" {
        match state.daytona.check(&input.value).await {
            Ok(DaytonaCheck::Valid) => {}
            Ok(DaytonaCheck::Invalid(message)) => {
                return Err(HttpError::new(StatusCode::UNPROCESSABLE_ENTITY, message));
            }
            Err(_) => {
                return Err(HttpError::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "daytona credential validation failed",
                ));
            }
        }
    }
    state
        .store
        .set_secret(
            scope,
            &input.name,
            &input.value,
            input.secret_type,
            input.description.as_deref(),
        )
        .await
        .map_err(|error| store_error(error, Resource::Secrets))
}

async fn delete_secret(
    State(state): State<VaultState>,
    Extension(context): Extension<RequestContext>,
    body: Result<Json<DeleteSecretRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Json(input) = match body {
        Ok(body) => body,
        Err(error) => return state.error(body_error(error), context.request_id),
    };
    let result = state
        .store
        .remove_secret(&context.scope, &input.name)
        .await
        .map_err(|error| store_error(error, Resource::Secrets));
    respond_empty(&state, &context, result)
}

async fn list_variables(
    State(state): State<VaultState>,
    Extension(context): Extension<RequestContext>,
) -> Response {
    let result = state
        .store
        .list_variables(&context.scope)
        .await
        .map(|data| json!({ "data": data }))
        .map_err(|error| store_error(error, Resource::Variables));
    respond(&state, &context, result)
}

async fn create_variable(
    State(state): State<VaultState>,
    Extension(context): Extension<RequestContext>,
    body: Result<Json<CreateVariableRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Json(input) = match body {
        Ok(body) => body,
        Err(error) => return state.error(body_error(error), context.request_id),
    };
    let result = state
        .store
        .set_variable(
            &context.scope,
            &input.name,
            &input.value,
            input.description.as_deref(),
        )
        .await
        .map_err(|error| store_error(error, Resource::Variables));
    respond(&state, &context, result)
}

async fn get_variable(
    State(state): State<VaultState>,
    Extension(context): Extension<RequestContext>,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> Response {
    let result = state
        .store
        .get_variable(&context.scope, &name)
        .await
        .map_err(|error| store_error(error, Resource::Variables))
        .and_then(|variable| {
            variable.ok_or_else(|| {
                HttpError::new(
                    StatusCode::NOT_FOUND,
                    format!("variable not found: {name}"),
                )
            })
        });
    respond(&state, &context, result)
}

async fn update_variable(
    State(state): State<VaultState>,
    Extension(context): Extension<RequestContext>,
    axum::extract::Path(name): axum::extract::Path<String>,
    body: Result<Json<UpdateVariableRequest>, axum::extract::rejection::JsonRejection>,
) -> Response {
    let Json(input) = match body {
        Ok(body) => body,
        Err(error) => return state.error(body_error(error), context.request_id),
    };
    let result = state
        .store
        .update_variable(
            &context.scope,
            &name,
            &input.value,
            input.description.as_deref(),
        )
        .await
        .map_err(|error| store_error(error, Resource::Variables));
    respond(&state, &context, result)
}

async fn delete_variable(
    State(state): State<VaultState>,
    Extension(context): Extension<RequestContext>,
    axum::extract::Path(name): axum::extract::Path<String>,
) -> Response {
    let result = state
        .store
        .remove_variable(&context.scope, &name)
        .await
        .map_err(|error| store_error(error, Resource::Variables));
    respond_empty(&state, &context, result)
}
