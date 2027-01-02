#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get};
use axum::{Extension, Json, Router};
use futures_util::StreamExt as _;
use rig_reqwest::reqwest;
use serde::{Deserialize, Serialize};
use serde_json::json;

use scarlett_runtime::api_vault::{
    SecretMetadata, SecretType, Variable, VaultError, VaultScope, VaultStore,
    validate_bootstrap_name, validate_oauth,
};

use super::super::contract::error::ApiError;
use super::super::contract::project::ProjectScope;
use super::super::contract::request_id::RequestId;

const DAYTONA_BASE_URL: &str = "https://app.daytona.io/api";
const DAYTONA_TIMEOUT: Duration = Duration::from_secs(15);
const DAYTONA_RESPONSE_LIMIT: usize = 64 * 1024;
const REQUIRED_PERMISSIONS: [&str; 4] = [
    "write:snapshots",
    "delete:snapshots",
    "write:sandboxes",
    "delete:sandboxes",
];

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
    daytona: Arc<dyn DaytonaProbe>,
}

impl VaultState {
    pub fn new(store: Arc<dyn VaultStorePort>, daytona: Arc<dyn DaytonaProbe>) -> Self {
        Self { store, daytona }
    }
}

#[derive(Clone)]
pub struct HttpDaytonaProbe {
    client: reqwest::Client,
    base_url: String,
    organization_id: Option<String>,
}

impl HttpDaytonaProbe {
    pub fn new(
        client: reqwest::Client,
        base_url: impl Into<String>,
        organization_id: Option<String>,
    ) -> Self {
        Self {
            client,
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            organization_id,
        }
    }

    pub fn from_environment() -> Result<Self, DaytonaProbeError> {
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(DAYTONA_TIMEOUT)
            .build()
            .map_err(|error| DaytonaProbeError {
                message: error.to_string(),
            })?;
        let base_url = crate::launch_environment::var("DAYTONA_API_URL")
            .unwrap_or_else(|| DAYTONA_BASE_URL.to_owned());
        let organization_id = crate::launch_environment::var("DAYTONA_ORGANIZATION_ID");
        Ok(Self::new(client, base_url, organization_id))
    }
}

#[derive(Deserialize)]
struct DaytonaKey {
    #[serde(default)]
    permissions: Vec<String>,
}

#[async_trait]
impl DaytonaProbe for HttpDaytonaProbe {
    async fn check(&self, api_key: &str) -> Result<DaytonaCheck, DaytonaProbeError> {
        let mut request = self
            .client
            .get(format!("{}/api-keys/current", self.base_url))
            .bearer_auth(api_key);
        if let Some(organization) = &self.organization_id {
            request = request.header("X-Daytona-Organization-ID", organization);
        }
        let response = request.send().await.map_err(|error| DaytonaProbeError {
            message: error.to_string(),
        })?;
        if matches!(
            response.status(),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
        ) {
            return Ok(DaytonaCheck::Invalid(
                "Daytona API key was rejected. Regenerate the key with all snapshot and sandbox scopes."
                    .to_owned(),
            ));
        }
        if !response.status().is_success() {
            return Err(DaytonaProbeError {
                message: format!("Daytona returned {}", response.status()),
            });
        }
        let body = read_daytona_body(response).await?;
        let key =
            serde_json::from_slice::<DaytonaKey>(&body).map_err(|error| DaytonaProbeError {
                message: error.to_string(),
            })?;
        let missing = REQUIRED_PERMISSIONS
            .iter()
            .filter(|required| !key.permissions.iter().any(|actual| actual == *required))
            .copied()
            .collect::<Vec<_>>();
        if missing.is_empty() {
            Ok(DaytonaCheck::Valid)
        } else {
            Ok(DaytonaCheck::Invalid(format!(
                "Daytona API key is missing required scopes: {}. Regenerate the key with all snapshot and sandbox scopes.",
                missing.join(", ")
            )))
        }
    }
}

async fn read_daytona_body(response: reqwest::Response) -> Result<Vec<u8>, DaytonaProbeError> {
    if response
        .content_length()
        .is_some_and(|length| length > DAYTONA_RESPONSE_LIMIT as u64)
    {
        return Err(DaytonaProbeError {
            message: "Daytona response exceeded the 64 KiB limit".to_owned(),
        });
    }
    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|error| DaytonaProbeError {
            message: error.to_string(),
        })?;
        if body
            .len()
            .checked_add(chunk.len())
            .is_none_or(|length| length > DAYTONA_RESPONSE_LIMIT)
        {
            return Err(DaytonaProbeError {
                message: "Daytona response exceeded the 64 KiB limit".to_owned(),
            });
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

#[derive(Deserialize)]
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

#[derive(Deserialize)]
struct CreateVariableRequest {
    name: String,
    value: String,
    description: Option<String>,
}

#[derive(Deserialize)]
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
        .route(
            "/api/v1/secrets",
            get(list_secrets).post(create_secret).delete(delete_secret),
        )
        .route(
            "/api/v1/variables",
            get(list_variables).post(create_variable),
        )
        .route(
            "/api/v1/variables/{name}",
            get(get_variable)
                .put(update_variable)
                .delete(delete_variable),
        )
        .with_state(state)
}

pub fn production(storage: &super::super::ProjectReads) -> Router {
    configured(storage).unwrap_or_else(|_| unavailable_router())
}

fn unavailable_router() -> Router {
    Router::new()
        .route("/api/v1/secrets", any(unavailable))
        .route("/api/v1/variables", any(unavailable))
        .route("/api/v1/variables/{name}", any(unavailable))
}

async fn unavailable(Extension(request_id): Extension<RequestId>) -> Response {
    error_response(
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "Secret and variable storage is unavailable",
        ),
        request_id,
    )
}

fn configured(storage: &super::super::ProjectReads) -> Result<Router, VaultError> {
    let raw = crate::launch_environment::var("FACTORY_CREDENTIAL_ENCRYPTION_KEY")
        .ok_or(VaultError::Corrupt("encryption key is not configured"))?;
    let store = VaultStore::from_config_key(storage.pool.clone(), &raw)?;
    let daytona = HttpDaytonaProbe::from_environment()
        .map_err(|_| VaultError::Corrupt("Daytona credential probe could not be configured"))?;
    Ok(router(VaultState::new(Arc::new(store), Arc::new(daytona))))
}

fn vault_scope(scope: &ProjectScope) -> Result<VaultScope, ApiError> {
    VaultScope::new(scope.org_id(), scope.project_id().to_string())
        .map_err(|_| ApiError::bad_request("Invalid project scope"))
}

fn body_error(error: JsonRejection) -> ApiError {
    let status = if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
        StatusCode::PAYLOAD_TOO_LARGE
    } else {
        StatusCode::BAD_REQUEST
    };
    ApiError::new(status, "Invalid request body")
}

fn store_error(error: VaultError, resource: Resource) -> ApiError {
    match error {
        VaultError::InvalidSecretName => ApiError::bad_request("invalid secret name"),
        VaultError::InvalidVariableName => ApiError::bad_request("invalid variable name"),
        VaultError::BootstrapSecret(name) => ApiError::bad_request(format!(
            "{name} is a bootstrap secret; configure it with process env or server.env"
        )),
        VaultError::SecretNotFound(name) => {
            ApiError::not_found(format!("secret not found: {name}"))
        }
        VaultError::VariableNotFound(name) => {
            ApiError::not_found(format!("variable not found: {name}"))
        }
        VaultError::Nul(field) => {
            ApiError::bad_request(format!("{field} contains a NUL character"))
        }
        VaultError::InvalidOauth => ApiError::bad_request("invalid oauth credential JSON"),
        VaultError::InvalidScope(field) => ApiError::bad_request(format!("invalid {field}")),
        VaultError::Corrupt(_) | VaultError::Encryption | VaultError::Database(_) => {
            let detail = match resource {
                Resource::Secrets => "secret store operation failed",
                Resource::Variables => "database error",
            };
            ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, detail)
        }
    }
}

fn error_response(error: ApiError, request_id: RequestId) -> Response {
    error.encode_run_api(Some(request_id))
}

fn respond<T: Serialize>(request_id: RequestId, result: Result<T, ApiError>) -> Response {
    match result {
        Ok(value) => (StatusCode::OK, Json(value)).into_response(),
        Err(error) => error_response(error, request_id),
    }
}

fn respond_empty(request_id: RequestId, result: Result<(), ApiError>) -> Response {
    match result {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => error_response(error, request_id),
    }
}

async fn list_secrets(
    State(state): State<VaultState>,
    Extension(scope): Extension<ProjectScope>,
    Extension(request_id): Extension<RequestId>,
) -> Response {
    let result = match vault_scope(&scope) {
        Ok(scope) => state
            .store
            .list_secrets(&scope)
            .await
            .map(|data| json!({ "data": data }))
            .map_err(|error| store_error(error, Resource::Secrets)),
        Err(error) => Err(error),
    };
    respond(request_id, result)
}

async fn create_secret(
    State(state): State<VaultState>,
    Extension(scope): Extension<ProjectScope>,
    Extension(request_id): Extension<RequestId>,
    body: Result<Json<CreateSecretRequest>, JsonRejection>,
) -> Response {
    let Json(input) = match body {
        Ok(body) => body,
        Err(error) => return error_response(body_error(error), request_id),
    };
    let result = match vault_scope(&scope) {
        Ok(scope) => create_secret_value(&state, &scope, input).await,
        Err(error) => Err(error),
    };
    respond(request_id, result)
}

async fn create_secret_value(
    state: &VaultState,
    scope: &VaultScope,
    input: CreateSecretRequest,
) -> Result<SecretMetadata, ApiError> {
    validate_bootstrap_name(&input.name).map_err(|error| store_error(error, Resource::Secrets))?;
    if input.secret_type == SecretType::Oauth {
        validate_oauth(&input.value).map_err(|error| store_error(error, Resource::Secrets))?;
    }
    if input.secret_type == SecretType::Token && input.name == "DAYTONA_API_KEY" {
        match state.daytona.check(&input.value).await {
            Ok(DaytonaCheck::Valid) => {}
            Ok(DaytonaCheck::Invalid(message)) => {
                return Err(ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, message));
            }
            Err(_) => {
                return Err(ApiError::new(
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
    Extension(scope): Extension<ProjectScope>,
    Extension(request_id): Extension<RequestId>,
    body: Result<Json<DeleteSecretRequest>, JsonRejection>,
) -> Response {
    let Json(input) = match body {
        Ok(body) => body,
        Err(error) => return error_response(body_error(error), request_id),
    };
    let result = match vault_scope(&scope) {
        Ok(scope) => state
            .store
            .remove_secret(&scope, &input.name)
            .await
            .map_err(|error| store_error(error, Resource::Secrets)),
        Err(error) => Err(error),
    };
    respond_empty(request_id, result)
}

async fn list_variables(
    State(state): State<VaultState>,
    Extension(scope): Extension<ProjectScope>,
    Extension(request_id): Extension<RequestId>,
) -> Response {
    let result = match vault_scope(&scope) {
        Ok(scope) => state
            .store
            .list_variables(&scope)
            .await
            .map(|data| json!({ "data": data }))
            .map_err(|error| store_error(error, Resource::Variables)),
        Err(error) => Err(error),
    };
    respond(request_id, result)
}

async fn create_variable(
    State(state): State<VaultState>,
    Extension(scope): Extension<ProjectScope>,
    Extension(request_id): Extension<RequestId>,
    body: Result<Json<CreateVariableRequest>, JsonRejection>,
) -> Response {
    let Json(input) = match body {
        Ok(body) => body,
        Err(error) => return error_response(body_error(error), request_id),
    };
    let result = match vault_scope(&scope) {
        Ok(scope) => state
            .store
            .set_variable(
                &scope,
                &input.name,
                &input.value,
                input.description.as_deref(),
            )
            .await
            .map_err(|error| store_error(error, Resource::Variables)),
        Err(error) => Err(error),
    };
    respond(request_id, result)
}

async fn get_variable(
    State(state): State<VaultState>,
    Extension(scope): Extension<ProjectScope>,
    Path(name): Path<String>,
    Extension(request_id): Extension<RequestId>,
) -> Response {
    let result = match vault_scope(&scope) {
        Ok(scope) => state
            .store
            .get_variable(&scope, &name)
            .await
            .map_err(|error| store_error(error, Resource::Variables))
            .and_then(|variable| {
                variable.ok_or_else(|| ApiError::not_found(format!("variable not found: {name}")))
            }),
        Err(error) => Err(error),
    };
    respond(request_id, result)
}

async fn update_variable(
    State(state): State<VaultState>,
    Extension(scope): Extension<ProjectScope>,
    Path(name): Path<String>,
    Extension(request_id): Extension<RequestId>,
    body: Result<Json<UpdateVariableRequest>, JsonRejection>,
) -> Response {
    let Json(input) = match body {
        Ok(body) => body,
        Err(error) => return error_response(body_error(error), request_id),
    };
    let result = match vault_scope(&scope) {
        Ok(scope) => state
            .store
            .update_variable(&scope, &name, &input.value, input.description.as_deref())
            .await
            .map_err(|error| store_error(error, Resource::Variables)),
        Err(error) => Err(error),
    };
    respond(request_id, result)
}

async fn delete_variable(
    State(state): State<VaultState>,
    Extension(scope): Extension<ProjectScope>,
    Path(name): Path<String>,
    Extension(request_id): Extension<RequestId>,
) -> Response {
    let result = match vault_scope(&scope) {
        Ok(scope) => state
            .store
            .remove_variable(&scope, &name)
            .await
            .map_err(|error| store_error(error, Resource::Variables)),
        Err(error) => Err(error),
    };
    respond_empty(request_id, result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daytona_probe_rejects_invalid_base_urls_without_a_request() {
        let probe = HttpDaytonaProbe::new(reqwest::Client::new(), "not a url", None);
        let result = futures_executor::block_on(probe.check("secret"));
        assert!(result.is_err());
    }

    async fn serve_daytona(
        status: StatusCode,
        permissions: Vec<String>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let app = Router::new().route(
            "/api-keys/current",
            get(move |headers: axum::http::HeaderMap| {
                let permissions = permissions.clone();
                async move {
                    assert_eq!(
                        headers
                            .get(header::AUTHORIZATION)
                            .and_then(|value| value.to_str().ok()),
                        Some("Bearer daytona-test-key")
                    );
                    assert_eq!(
                        headers
                            .get("x-daytona-organization-id")
                            .and_then(|value| value.to_str().ok()),
                        Some("org-test")
                    );
                    (status, Json(json!({ "permissions": permissions })))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap_or_else(|error| panic!("listener: {error}"));
        let address = listener
            .local_addr()
            .unwrap_or_else(|error| panic!("address: {error}"));
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        (format!("http://{address}"), task)
    }

    fn probe(base_url: String) -> HttpDaytonaProbe {
        HttpDaytonaProbe::new(
            reqwest::Client::new(),
            base_url,
            Some("org-test".to_owned()),
        )
    }

    #[tokio::test]
    async fn daytona_probe_checks_headers_and_reports_missing_scopes_in_order() {
        let (base_url, server) = serve_daytona(
            StatusCode::OK,
            vec!["write:snapshots".to_owned(), "delete:sandboxes".to_owned()],
        )
        .await;
        let result = probe(base_url).check("daytona-test-key").await;
        server.abort();
        assert_eq!(
            result.unwrap_or_else(|error| panic!("probe: {error:?}")),
            DaytonaCheck::Invalid(
                "Daytona API key is missing required scopes: delete:snapshots, write:sandboxes. Regenerate the key with all snapshot and sandbox scopes.".to_owned()
            )
        );
    }

    #[tokio::test]
    async fn daytona_probe_distinguishes_rejection_from_upstream_failure() {
        for status in [StatusCode::UNAUTHORIZED, StatusCode::FORBIDDEN] {
            let (base_url, server) = serve_daytona(status, Vec::new()).await;
            let result = probe(base_url).check("daytona-test-key").await;
            server.abort();
            assert!(matches!(
                result.unwrap_or_else(|error| panic!("probe: {error:?}")),
                DaytonaCheck::Invalid(_)
            ));
        }
        let (base_url, server) = serve_daytona(StatusCode::INTERNAL_SERVER_ERROR, Vec::new()).await;
        let result = probe(base_url).check("daytona-test-key").await;
        server.abort();
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn daytona_probe_rejects_chunked_responses_over_the_limit() {
        let app = Router::new().route(
            "/api-keys/current",
            get(|| async {
                axum::body::Body::from_stream(tokio_stream::iter([
                    Ok::<_, std::io::Error>(bytes::Bytes::from(vec![b' '; DAYTONA_RESPONSE_LIMIT])),
                    Ok::<_, std::io::Error>(bytes::Bytes::from_static(b" ")),
                ]))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap_or_else(|error| panic!("listener: {error}"));
        let address = listener
            .local_addr()
            .unwrap_or_else(|error| panic!("address: {error}"));
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let result = probe(format!("http://{address}"))
            .check("daytona-test-key")
            .await;
        server.abort();
        let message = match result.unwrap_or_else(|error| panic!("probe failed: {error:?}")) {
            DaytonaCheck::Invalid(message) => message,
            DaytonaCheck::Valid => panic!("oversized response was accepted"),
        };
        assert!(message.contains("64 KiB limit"));
    }

    #[test]
    fn request_id_errors_keep_the_run_api_shape() {
        let response = error_response(ApiError::bad_request("bad"), RequestId::new());
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            response
                .headers()
                .get(header::CONTENT_TYPE)
                .and_then(|value| value.to_str().ok()),
            Some("application/json")
        );
    }
}
