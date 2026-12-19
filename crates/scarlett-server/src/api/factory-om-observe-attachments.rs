use std::sync::Arc;

use axum::{
    Extension,
    body::to_bytes,
    extract::{Path, Request},
    http::{HeaderMap, StatusCode},
    response::Response,
};
use scarlett_runtime::memory::om::{
    config::auth_provider_id,
    config_routes::{AuthState, CatalogModel, OmAddress, OmConfigPorts, Outcome, get_om_config},
    config_writes::{ConfigWrite, JsonBody},
    local_credentials::LocalCredentials,
};
use scarlett_runtime::pg::memory_settings::PgOmSettingsStore;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::{
    CustomProviders, ProjectReads, factory_mastra_api_agent_controller::Registry,
    factory_model_credential_reads::CredentialStatus, factory_model_projection::CredentialKind,
    factory_projects, factory_request_gate, native_json,
};
use crate::catalog_environment::{self, CatalogState};

const BODY_LIMIT: usize = 65_536;
const LOCAL_USER: &str = "local";

fn usable(record: &CredentialStatus) -> bool {
    match record.kind {
        Some(CredentialKind::Oauth) => true,
        Some(CredentialKind::ApiKey) => record.api_key_nonblank == Some(true),
        _ => false,
    }
}

struct CatalogCredentials<'a>(&'a [CredentialStatus]);

impl LocalCredentials for CatalogCredentials<'_> {
    fn oauth(&self, credential_id: &str) -> bool {
        self.0.iter().any(|record| {
            record.kind == Some(CredentialKind::Oauth)
                && auth_provider_id(&record.provider) == credential_id
        })
    }

    fn stored_api_key(&self, provider: &str) -> bool {
        self.0.iter().any(|record| {
            record.kind == Some(CredentialKind::ApiKey)
                && record.api_key_nonblank == Some(true)
                && record.provider == provider
        })
    }

    fn direct_api_key(&self, _provider: &str) -> bool {
        false
    }
}

enum Operation {
    Read(OmAddress),
    Write(ConfigWrite),
}

enum WriteRoute<'a> {
    ObserveAttachments,
    Thresholds,
    Model(&'a str),
}

impl WriteRoute<'_> {
    fn parse(self, body: &JsonBody) -> Result<ConfigWrite, Outcome> {
        match self {
            Self::ObserveAttachments => ConfigWrite::parse_observe_attachments(body),
            Self::Thresholds => ConfigWrite::parse_thresholds(body),
            Self::Model(role) => ConfigWrite::parse_model(role, body),
        }
    }
}

impl Operation {
    fn address(&self) -> &OmAddress {
        match self {
            Self::Read(address) => address,
            Self::Write(write) => write.address(),
        }
    }

    fn run(self, ports: &OmConfigPorts<'_>) -> Outcome {
        match self {
            Self::Read(address) => get_om_config(ports, &address),
            Self::Write(write) => write.persist(ports),
        }
    }
}

fn respond(outcome: Outcome, headers: &HeaderMap) -> Response {
    match outcome {
        Outcome::Json { status, body } => native_json(
            StatusCode::from_u16(status).map_or(StatusCode::INTERNAL_SERVER_ERROR, |code| code),
            body,
            headers,
        ),
        Outcome::Threw(message) | Outcome::TenantPathRequired(message) => {
            tracing::debug!(
                reason = message,
                "OM config request did not produce a JSON outcome"
            );
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "internal_error"}),
                headers,
            )
        }
    }
}

fn unauthorized(headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::UNAUTHORIZED,
        json!({"error": "unauthorized"}),
        headers,
    )
}

#[tracing::instrument(skip_all)]
pub(super) async fn get(
    Extension(domain): Extension<Arc<CustomProviders>>,
    Extension(projects): Extension<ProjectReads>,
    Extension(registry): Extension<Arc<Registry>>,
    request: Request,
) -> Response {
    let headers = request.headers();
    if !factory_request_gate::local_request(&request) {
        return unauthorized(headers);
    }
    let pairs: super::QueryPairs<'_> =
        form_urlencoded::parse(request.uri().query().map_or("", |query| query).as_bytes())
            .collect();
    let param = |name: &str| {
        pairs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.to_string())
    };
    let address = OmAddress {
        session_id: param("sessionId"),
        thread_id: param("threadId"),
        resource_id: param("resourceId"),
        factory_id: param("factoryId"),
    };
    run(
        Operation::Read(address),
        &domain,
        &projects,
        &registry,
        headers,
    )
    .await
}

pub(super) async fn put_observe_attachments(
    Extension(domain): Extension<Arc<CustomProviders>>,
    Extension(projects): Extension<ProjectReads>,
    Extension(registry): Extension<Arc<Registry>>,
    request: Request,
) -> Response {
    put(
        WriteRoute::ObserveAttachments,
        &domain,
        &projects,
        &registry,
        request,
    )
    .await
}

pub(super) async fn put_thresholds(
    Extension(domain): Extension<Arc<CustomProviders>>,
    Extension(projects): Extension<ProjectReads>,
    Extension(registry): Extension<Arc<Registry>>,
    request: Request,
) -> Response {
    put(
        WriteRoute::Thresholds,
        &domain,
        &projects,
        &registry,
        request,
    )
    .await
}

pub(super) async fn put_model(
    Path(role): Path<String>,
    Extension(domain): Extension<Arc<CustomProviders>>,
    Extension(projects): Extension<ProjectReads>,
    Extension(registry): Extension<Arc<Registry>>,
    request: Request,
) -> Response {
    put(
        WriteRoute::Model(&role),
        &domain,
        &projects,
        &registry,
        request,
    )
    .await
}

#[tracing::instrument(skip_all)]
async fn put(
    route: WriteRoute<'_>,
    domain: &CustomProviders,
    projects: &ProjectReads,
    registry: &Registry,
    request: Request,
) -> Response {
    if !factory_request_gate::local_request(&request) {
        return unauthorized(request.headers());
    }
    let (parts, body) = request.into_parts();
    let body = match to_bytes(body, BODY_LIMIT).await {
        Ok(bytes) => serde_json::from_slice(&bytes).map_or(JsonBody::Malformed, JsonBody::Parsed),
        Err(_) => JsonBody::Malformed,
    };
    match route.parse(&body) {
        Ok(write) => {
            run(
                Operation::Write(write),
                domain,
                projects,
                registry,
                &parts.headers,
            )
            .await
        }
        Err(outcome) => respond(outcome, &parts.headers),
    }
}

async fn run(
    operation: Operation,
    domain: &CustomProviders,
    projects: &ProjectReads,
    registry: &Registry,
    headers: &HeaderMap,
) -> Response {
    let address = operation.address();
    if let Err(outcome) = address.validate_session_context() {
        return respond(outcome, headers);
    }
    if let Err(response) = catalog_state(projects, headers) {
        return response;
    }
    let Ok((credentials, providers)) = domain.model_catalog_data(LOCAL_USER, None).await else {
        return native_json(
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": "model_catalog_unavailable"}),
            headers,
        );
    };
    let live_model = match live_model(&projects.pool, registry, address).await {
        Ok(model) => model,
        Err(error) => {
            tracing::warn!(%error, "OM live session model lookup failed");
            return respond(Outcome::Threw("session model lookup failed"), headers);
        }
    };
    let factory_default = match (live_model.as_ref(), address.factory()) {
        (None, Some(id)) => factory_default(&projects.pool, id).await,
        _ => None,
    };
    let catalog: Vec<_> = credentials
        .status
        .iter()
        .map(|record| CatalogModel {
            provider: record.provider.clone(),
            has_api_key: usable(record),
        })
        .collect();
    let custom_providers: Vec<_> = providers
        .into_iter()
        .filter(|provider| provider.is_callable())
        .map(|provider| provider.id)
        .collect();
    let store = PgOmSettingsStore::new(projects.pool.clone(), tokio::runtime::Handle::current());
    let session_model = |_: &str| live_model.clone();
    let ports = OmConfigPorts {
        store: Some(&store),
        auth: AuthState::Disabled,
        catalog: &catalog,
        gateway_key: projects.catalog_state != CatalogState::Uncredentialed
            && catalog_environment::server_gateway_key(),
        custom_providers: &custom_providers,
        session_model: &session_model,
        factory_default,
        mode_default: Some(registry.build_model.clone()),
        local: &CatalogCredentials(&credentials.status),
        tenant_credentials: &[],
        deployment_providers: &[],
        tenant_gateway_models: &[],
    };
    respond(operation.run(&ports), headers)
}

async fn live_model(
    pool: &PgPool,
    registry: &Registry,
    address: &OmAddress,
) -> Result<Option<String>, sqlx::Error> {
    match address.session_id.as_deref().filter(|id| !id.is_empty()) {
        Some(id) => registry.live_model_id(pool, id).await,
        None => Ok(None),
    }
}

fn catalog_state(projects: &ProjectReads, headers: &HeaderMap) -> Result<(), Response> {
    if projects.catalog_state == CatalogState::GatewayV2NoKey {
        return Err(native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": "Missing MASTRA_GATEWAY_API_KEY environment variable"}),
            headers,
        ));
    }
    if projects.native_features
        && !projects.cold_model_catalog
        && !projects.catalog_state.serves_models()
    {
        return Err(super::factory_model_catalog::unavailable(headers));
    }
    Ok(())
}

async fn factory_default(pool: &PgPool, id: &str) -> Option<String> {
    if !factory_projects::is_uuid(id) {
        return None;
    }
    let row = sqlx::query_as::<
        _,
        (
            Option<Value>,
            Option<String>,
            Option<String>,
            Option<String>,
        ),
    >(
        "SELECT model_packs, default_model_pack_id, default_model_id, default_thinking_level
         FROM public.factory_projects WHERE id = $1::uuid",
    )
    .bind(id)
    .fetch_optional(pool)
    .await;
    let (packs, pack_id, model, thinking) = match row {
        Ok(row) => row?,
        Err(error) => {
            tracing::debug!(%error, "OM Factory fallback lookup failed");
            return None;
        }
    };
    let set = factory_projects::pack_set(
        packs,
        pack_id,
        model,
        factory_projects::column_thinking_level(thinking.as_deref()),
    );
    factory_projects::default_model(&set)?
        .get("modelId")?
        .as_str()
        .map(str::to_owned)
}

#[cfg(test)]
#[path = "factory-om-observe-attachments-tests.rs"]
mod tests;
