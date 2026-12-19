use std::sync::Arc;

use axum::{
    Extension,
    extract::Request,
    http::{HeaderMap, Method, StatusCode},
    response::Response,
};
use serde_json::json;

use super::{
    CustomProviders, ProjectReads, factory_controller_catalog_runtime as runtime,
    factory_model_catalog,
    factory_model_credential_reads::CredentialCatalog,
    factory_model_projection::CredentialKind,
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
        (CredentialCatalog::default(), Vec::new())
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
    custom_providers: &[super::factory_catalog_custom_reads::ProviderInfo],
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
        tenant_credentials: Some(tenant_descriptors(credentials)),
        custom_providers: custom_provider_descriptors(custom_providers),
        server_gateway_key: projects.catalog_state == CatalogState::GatewayKey,
        ..Default::default()
    };
    factory_provider_config::project(&input)
        .map_err(|_| factory_model_catalog::unavailable(headers))
}

fn tenant_descriptors(credentials: &CredentialCatalog) -> Vec<CredentialDescriptor> {
    credentials
        .status
        .iter()
        .filter_map(|status| {
            let credential_type = match status.kind {
                Some(CredentialKind::Oauth) => "oauth",
                Some(CredentialKind::ApiKey) if status.api_key_nonblank == Some(true) => "api_key",
                _ => return None,
            };
            Some(CredentialDescriptor {
                provider: status.provider.clone(),
                scope: status.scope,
                credential_type: credential_type.to_owned(),
                refresh_failed: status.refresh_failed,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::factory_model_projection::CredentialScope;
    use super::*;

    #[test]
    fn provider_settings_report_usable_credentials_only() {
        let credentials = CredentialCatalog {
            grants: Vec::new(),
            status: vec![
                status(
                    "openai-codex",
                    CredentialScope::User,
                    Some(CredentialKind::ApiKey),
                    Some(true),
                ),
                status(
                    "anthropic",
                    CredentialScope::User,
                    Some(CredentialKind::ApiKey),
                    Some(false),
                ),
                status("xai", CredentialScope::User, None, None),
                status(
                    "github-copilot",
                    CredentialScope::Org,
                    Some(CredentialKind::Oauth),
                    None,
                ),
            ],
        };
        let input = ProviderProjectionInput {
            models: ["openai", "anthropic", "xai", "github-copilot"]
                .into_iter()
                .map(|provider| CatalogCandidate {
                    provider: provider.to_owned(),
                    api_key_env_var: None,
                    has_api_key: false,
                    environment_key_present: false,
                })
                .collect(),
            tenant_credentials: Some(tenant_descriptors(&credentials)),
            ..Default::default()
        };
        let result = factory_provider_config::project(&input).expect("synthetic projection");
        let provider = |name: &str| {
            result
                .iter()
                .find(|provider| provider.provider == name)
                .unwrap()
        };
        assert_eq!(provider("openai").source, "stored-user");
        assert_eq!(
            provider("openai").user_credential.as_deref(),
            Some("api_key")
        );
        assert_eq!(provider("github-copilot").source, "oauth-org");
        for name in ["anthropic", "xai"] {
            assert_eq!(provider(name).source, "none");
            assert_eq!(provider(name).user_credential, None);
        }
    }

    fn status(
        provider: &str,
        scope: CredentialScope,
        kind: Option<CredentialKind>,
        api_key_nonblank: Option<bool>,
    ) -> super::super::factory_model_credential_reads::CredentialStatus {
        super::super::factory_model_credential_reads::CredentialStatus {
            provider: provider.to_owned(),
            scope,
            kind,
            api_key_nonblank,
            refresh_failed: false,
        }
    }
}

fn env_key_present(name: Option<&str>) -> bool {
    name.filter(|name| !name.is_empty())
        .is_some_and(|name| std::env::var(name).is_ok_and(|value| !value.is_empty()))
}

fn custom_provider_descriptors(
    custom: &[super::factory_catalog_custom_reads::ProviderInfo],
) -> Vec<CustomProviderDescriptor> {
    custom
        .iter()
        .map(|provider| CustomProviderDescriptor {
            provider_id: provider.id.clone(),
            scope: provider.scope,
        })
        .collect()
}
