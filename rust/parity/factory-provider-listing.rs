use std::sync::Arc;

use axum::{
    Extension,
    extract::Request,
    http::{HeaderMap, Method, StatusCode},
    response::Response,
};
use serde_json::{Value, json};

use super::{
    CustomProviders, ProjectReads, factory_controller_catalog_runtime as runtime,
    factory_model_catalog,
    factory_model_credential_reads::CredentialCatalog,
    factory_model_projection::{CredentialKind, CredentialScope},
    factory_provider_config::{
        self, CatalogCandidate, CredentialDescriptor, CustomProviderDescriptor,
        ProviderProjectionInput,
    },
    factory_request_gate, factory_route_registry, native_json,
};
use crate::catalog_environment::CatalogState;

pub(super) async fn providers(
    Extension(domain): Extension<Arc<CustomProviders>>,
    Extension(projects): Extension<ProjectReads>,
    request: Request,
) -> Response {
    let headers = request.headers();
    if request.method() != Method::GET {
        return factory_route_registry::not_found(headers);
    }
    let local = factory_request_gate::local_request(&request);
    let (credentials, custom_providers) = if local {
        let Ok(data) = domain.model_catalog_data("local", None).await else {
            return native_json(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"error": "model_catalog_unavailable"}),
                headers,
            );
        };
        data
    } else {
        (CredentialCatalog::default(), Value::Null)
    };
    let providers = match project_rows(&credentials, &custom_providers, &projects, headers) {
        Ok(rows) => rows,
        Err(response) => return response,
    };
    let mut body = json!({"providers": providers});
    if local {
        body["orgKeyAdmin"] = json!(true);
    }
    native_json(StatusCode::OK, body, headers)
}

fn project_rows(
    credentials: &CredentialCatalog,
    custom_providers: &Value,
    projects: &ProjectReads,
    headers: &HeaderMap,
) -> Result<Vec<factory_provider_config::ProviderInfo>, Response> {
    let models = runtime::tenant_fallback_v1_models().map_err(|_| {
        native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": "model_catalog_unavailable"}),
            headers,
        )
    })?;
    let input = ProviderProjectionInput {
        models: models
            .into_iter()
            .map(|model| CatalogCandidate {
                environment_key_present: env_key_present(model.api_key_env_var.as_deref()),
                provider: model.provider,
                api_key_env_var: model.api_key_env_var,
                has_api_key: model.has_api_key,
            })
            .collect(),
        tenant_credentials: Some(
            credentials
                .status
                .iter()
                .map(|status| CredentialDescriptor {
                    provider: status.provider.clone(),
                    scope: status.scope,
                    credential_type: match status.kind {
                        Some(CredentialKind::Oauth) => "oauth",
                        _ => "api_key",
                    }
                    .to_owned(),
                    refresh_failed: status.refresh_failed,
                })
                .collect(),
        ),
        custom_providers: custom_provider_descriptors(custom_providers),
        server_gateway_key: projects.catalog_state == CatalogState::GatewayKey,
        ..Default::default()
    };
    factory_provider_config::project(&input)
        .map_err(|_| factory_model_catalog::unavailable(headers))
}

fn env_key_present(name: Option<&str>) -> bool {
    name.filter(|name| !name.is_empty())
        .is_some_and(|name| std::env::var(name).is_ok_and(|value| !value.is_empty()))
}

fn custom_provider_descriptors(custom: &Value) -> Vec<CustomProviderDescriptor> {
    custom
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|provider| {
            let provider_id = provider.get("id")?.as_str()?;
            let scope = match provider.get("scope").and_then(Value::as_str)? {
                "user" => CredentialScope::User,
                "org" => CredentialScope::Org,
                _ => return None,
            };
            Some(CustomProviderDescriptor {
                provider_id: provider_id.to_owned(),
                scope,
            })
        })
        .collect()
}
