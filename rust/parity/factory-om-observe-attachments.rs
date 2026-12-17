use std::sync::Arc;

use axum::{
    Extension,
    body::to_bytes,
    extract::Request,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use mastra_memory::om::{
    config::auth_provider_id,
    config_routes::{AuthState, CatalogModel, OmAddress, OmConfigPorts, Outcome},
    config_writes::{JsonBody, put_observe_attachments},
    local_credentials::LocalCredentials,
};
use mastra_pg::memory_settings::PgOmSettingsStore;
use serde_json::{Value, json};

use super::{
    CustomProviders, ProjectReads, factory_model_credential_reads::CredentialStatus,
    factory_model_projection::{CredentialKind, CredentialScope}, factory_personal_models,
    factory_projects, factory_request_gate, native_json,
};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 65_536;
const INVALID_JSON_MESSAGE: &str = "Invalid JSON body";
const BAD_ATTACHMENTS_MESSAGE: &str = "value must be 'auto', true, or false";
const NULL_BODY_MESSAGE: &str = "Cannot read properties of null (reading 'sessionId')";
const SESSION_SCOPED_MESSAGE: &str = "Session-scoped memory settings are unavailable";
const INTERNAL_ERROR: &str = "internal_error";

fn usable(record: &CredentialStatus) -> bool {
    match record.kind {
        Some(CredentialKind::Oauth) => true,
        Some(CredentialKind::ApiKey) => record.api_key_nonblank == Some(true),
        _ => false,
    }
}

fn matches_provider(record_provider: &str, credential_id: &str) -> bool {
    record_provider == credential_id || auth_provider_id(record_provider) == credential_id
}

struct CatalogCredentials<'a> {
    records: &'a [CredentialStatus],
}

impl LocalCredentials for CatalogCredentials<'_> {
    fn oauth(&self, credential_id: &str) -> bool {
        self.records.iter().any(|record| {
            usable(record)
                && record.kind == Some(CredentialKind::Oauth)
                && matches_provider(&record.provider, credential_id)
        })
    }

    fn stored_api_key(&self, provider: &str) -> bool {
        self.records.iter().any(|record| {
            usable(record)
                && record.kind == Some(CredentialKind::ApiKey)
                && matches_provider(&record.provider, provider)
        })
    }

    fn direct_api_key(&self, _provider: &str) -> bool {
        false
    }
}

fn project_scope(project: &Value) -> CredentialScope {
    if project["project"]["modelScope"] == "user" {
        CredentialScope::User
    } else {
        CredentialScope::Org
    }
}

struct Context {
    scope: Option<CredentialScope>,
    factory_default: Option<String>,
}

fn memory_settings_unavailable(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::SERVICE_UNAVAILABLE,
        json!({
            "error": "memory_settings_unavailable",
            "message": mastra_memory::om::config_routes::MEMORY_SETTINGS_UNAVAILABLE_MESSAGE,
        }),
        headers,
    )
}

fn internal_error(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error": INTERNAL_ERROR}),
        headers,
    )
}

#[tracing::instrument(skip_all)]
pub(super) async fn handle(
    Extension(domain): Extension<Arc<CustomProviders>>,
    Extension(projects): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let local = factory_request_gate::local_request(&request);
    let headers = request.headers().clone();
    let (_, body) = request.into_parts();
    let bytes = match to_bytes(body, BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(error) => {
            tracing::warn!(%error, "observe-attachments request body exceeded the limit");
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": INVALID_JSON_MESSAGE}),
                &headers,
            );
        }
    };
    let parsed = match serde_json::from_slice::<Value>(&bytes) {
        Ok(value) => value,
        Err(error) => {
            tracing::debug!(%error, "observe-attachments request body was not valid JSON");
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": INVALID_JSON_MESSAGE}),
                &headers,
            );
        }
    };
    if parsed.is_null() {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": INTERNAL_ERROR, "message": NULL_BODY_MESSAGE}),
            &headers,
        );
    }
    let fields = parsed.as_object();
    match fields
        .and_then(|f| f.get("value"))
        .filter(|value| value.is_boolean() || value.as_str() == Some("auto"))
    {
        Some(_) => {}
        None => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error": BAD_ATTACHMENTS_MESSAGE}),
                &headers,
            );
        }
    }
    if !local {
        return native_json(
            StatusCode::UNAUTHORIZED,
            json!({"error": "unauthorized"}),
            &headers,
        );
    }
    let address = OmAddress::from_object(fields);
    let factory_id = address.factory();
    let context = match factory_id {
        Some(factory_id) => {
            let project = match factory_projects::get(&projects.pool, LOCAL, factory_id).await {
                Ok(Some(project)) => project,
                Ok(None) => {
                    return native_json(
                        StatusCode::NOT_FOUND,
                        json!({"error": "factory_project_not_found"}),
                        &headers,
                    );
                }
                Err(error) => {
                    tracing::warn!(%error, "factory project lookup failed");
                    return native_json(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({"error": "factory_project_lookup_failed"}),
                        &headers,
                    );
                }
            };
            Context {
                scope: Some(project_scope(&project)),
                factory_default: project["project"]["defaultModelId"]
                    .as_str()
                    .map(str::to_owned),
            }
        }
        None => Context {
            scope: None,
            factory_default: None,
        },
    };
    if address.session_id.is_some()
        || address.thread_id.is_some()
        || address.resource_id.is_some()
    {
        return native_json(
            StatusCode::NOT_IMPLEMENTED,
            json!({"error": SESSION_SCOPED_MESSAGE}),
            &headers,
        );
    }
    let mode_default = if factory_id.is_none() {
        match factory_personal_models::get(&projects.pool, LOCAL, LOCAL).await {
            Ok(defaults) => defaults.model_id,
            Err(error) => {
                tracing::warn!(%error, "personal model defaults lookup failed");
                return memory_settings_unavailable(&headers);
            }
        }
    } else {
        None
    };
    if projects.catalog_state == crate::catalog_environment::CatalogState::GatewayV2NoKey {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": "Missing MASTRA_GATEWAY_API_KEY environment variable"}),
            &headers,
        );
    }
    if projects.native_features
        && !projects.cold_model_catalog
        && !projects.catalog_state.serves_models()
    {
        return super::factory_model_catalog::unavailable(&headers);
    }
    let (credentials, custom_providers) =
        match domain.model_catalog_data(LOCAL, context.scope).await {
            Ok(data) => data,
            Err(_) => {
                return native_json(
                    StatusCode::SERVICE_UNAVAILABLE,
                    json!({"error": "model_catalog_unavailable"}),
                    &headers,
                );
            }
        };
    let catalog: Vec<CatalogModel> = credentials
        .status
        .iter()
        .map(|record| CatalogModel {
            provider: record.provider.clone(),
            has_api_key: usable(record),
        })
        .collect();
    let custom_ids: Vec<String> = custom_providers
        .iter()
        .map(|provider| provider.id.clone())
        .collect();
    let store = PgOmSettingsStore::new(
        projects.pool.clone(),
        tokio::runtime::Handle::current(),
    );
    let local_credentials = CatalogCredentials {
        records: &credentials.status,
    };
    let session_model = |_: &str| None;
    let ports = OmConfigPorts {
        store: Some(&store),
        auth: AuthState::Disabled,
        catalog: &catalog,
        gateway_key: crate::catalog_environment::server_gateway_key(),
        custom_providers: &custom_ids,
        session_model: &session_model,
        factory_default: context.factory_default,
        mode_default,
        local: &local_credentials,
        tenant_credentials: &[],
        deployment_providers: &[],
        tenant_gateway_models: &[],
    };
    match put_observe_attachments(&ports, &JsonBody::Parsed(parsed)) {
        Outcome::Json { status, body } => {
            let code =
                StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            native_json(code, body, &headers)
        }
        Outcome::Threw(message) => {
            tracing::error!(message, "observe-attachments handler threw unexpectedly");
            internal_error(&headers)
        }
        Outcome::TenantPathRequired(what) => {
            tracing::error!(what, "tenant memory settings path reached a local deployment");
            internal_error(&headers)
        }
    }
}

#[cfg(test)]
mod tests {
    use axum::{
        Router,
        body::{Body, to_bytes},
        extract::Request,
        http::{Method, StatusCode, header},
    };
    use replay_db_rs::{ReplayDb, ToolPaths};
    use serde_json::{Value, json};
    use std::error::Error;
    use std::sync::Arc;
    use tokio::sync::{Notify, watch};
    use tower::ServiceExt;

    use crate::units::factory_mastra_api_agent_controller::test_support::storage_at;

    const PATH: &str = "/web/config/om/observe-attachments";

    async fn fixture() -> Result<(Router, ReplayDb, watch::Sender<bool>), Box<dyn Error>> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let storage = storage_at(&db.url());
        crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
        let custom_providers = Arc::new(crate::units::CustomProviders::new(
            storage.pool.clone(),
            storage.sandbox_env_key.clone(),
            false,
        ));
        let (stop, shutdown) = watch::channel(false);
        let runtime = crate::units::DispatchRuntime::new(storage.pool.clone(), shutdown);
        let router = crate::units::router(
            storage,
            Arc::default(),
            Arc::new(Notify::new()),
            crate::units::Original::Disabled,
            runtime,
        )
        .layer(axum::Extension(Arc::clone(&custom_providers)));
        Ok((router, db, stop))
    }

    async fn send_put(
        router: &Router,
        body: Option<Value>,
    ) -> Result<(StatusCode, Value), Box<dyn Error>> {
        let request = Request::builder()
            .method(Method::PUT)
            .uri(PATH)
            .header(header::HOST, "localhost")
            .header(header::ORIGIN, "http://localhost")
            .header(header::CONTENT_TYPE, "application/json")
            .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))?;
        let response = router.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 65_536).await?;
        Ok((status, serde_json::from_slice(&bytes)?))
    }

    async fn send_raw(router: &Router, raw: &str) -> Result<(StatusCode, Value), Box<dyn Error>> {
        let request = Request::builder()
            .method(Method::PUT)
            .uri(PATH)
            .header(header::HOST, "localhost")
            .header(header::ORIGIN, "http://localhost")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(raw.to_string()))?;
        let response = router.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = to_bytes(response.into_body(), 65_536).await?;
        Ok((status, serde_json::from_slice(&bytes)?))
    }

    #[tokio::test]
    async fn invalid_value_returns_bad_request() -> Result<(), Box<dyn Error>> {
        let (router, _db, _stop) = fixture().await?;
        let (status, body) = send_put(&router, Some(json!({"value": "maybe"}))).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["error"], "value must be 'auto', true, or false");
        Ok(())
    }

    #[tokio::test]
    async fn malformed_json_returns_bad_request() -> Result<(), Box<dyn Error>> {
        let (router, _db, _stop) = fixture().await?;
        let (status, body) = send_raw(&router, "{not json").await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["error"], "Invalid JSON body");
        Ok(())
    }

    #[tokio::test]
    async fn null_body_returns_internal_error() -> Result<(), Box<dyn Error>> {
        let (router, _db, _stop) = fixture().await?;
        let (status, body) = send_raw(&router, "null").await?;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
        assert_eq!(body["error"], "internal_error");
        assert_eq!(
            body["message"],
            "Cannot read properties of null (reading 'sessionId')"
        );
        Ok(())
    }

    #[tokio::test]
    async fn session_bound_returns_not_implemented() -> Result<(), Box<dyn Error>> {
        let (router, _db, _stop) = fixture().await?;
        let (status, body) =
            send_put(&router, Some(json!({"sessionId": "s1", "value": true}))).await?;
        assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{body}");
        assert_eq!(body["error"], "Session-scoped memory settings are unavailable");
        Ok(())
    }

    #[tokio::test]
    async fn missing_factory_returns_not_found() -> Result<(), Box<dyn Error>> {
        let (router, _db, _stop) = fixture().await?;
        let (status, body) = send_put(
            &router,
            Some(json!({"factoryId": "00000000-0000-0000-0000-000000000000", "value": true})),
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(body["error"], "factory_project_not_found");
        Ok(())
    }
}