//! Native `GET /web/config/providers` for the loopback local-auth profile.
//!
//! Mirrors `routes/config.js` GET `/web/config/providers` with the local tenant: tenant credentials
//! are the sole credential source (`authStorage` is unset), there are no deployment providers and
//! no connect-with-Mastra-account. Rows come from the provider projection over the same catalog
//! candidates the models route projects. `project_rows` is shared with the key routes, whose
//! responses are the same projection without custom providers (`listTenantProviders`).

use std::sync::Arc;

use axum::{
    Extension,
    extract::Request,
    http::{HeaderMap, Method, StatusCode},
    response::Response,
};
use serde_json::{Value, json};

use super::{
    CustomProviders, ProjectReads, factory_catalog_routes::local_origin,
    factory_controller_catalog_runtime as runtime, factory_model_catalog,
    factory_model_credential_reads::CredentialCatalog, factory_model_projection as projection,
    factory_models_route, factory_provider_config, factory_route_registry, local_auth_host,
    native_json,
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
    if !local_auth_host(&request) || !local_origin(headers) {
        return factory_model_catalog::unavailable(headers);
    }
    let (credentials, custom_providers) = match domain.model_catalog_data().await {
        Ok(data) => data,
        Err(()) => {
            return native_json(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"error": "model_catalog_unavailable"}),
                headers,
            );
        }
    };
    match project_rows(&credentials, &custom_providers, &projects, headers) {
        Ok(providers) => native_json(
            StatusCode::OK,
            json!({"providers": providers, "orgKeyAdmin": true}),
            headers,
        ),
        Err(response) => response,
    }
}

/// The tenant provider rows over `credentials` and `custom_providers`. `Err` is the native error
/// response for a projection that cannot be built.
pub(super) fn project_rows(
    credentials: &CredentialCatalog,
    custom_providers: &Value,
    projects: &ProjectReads,
    headers: &HeaderMap,
) -> Result<Vec<factory_provider_config::ProviderInfo>, Response> {
    let tenant_credentials: Vec<runtime::TenantCredentialFact> = credentials
        .grants
        .iter()
        .map(|grant| runtime::TenantCredentialFact {
            provider: grant.provider.clone(),
            scope: match grant.scope {
                projection::CredentialScope::User => runtime::TenantCredentialScope::User,
                projection::CredentialScope::Org => runtime::TenantCredentialScope::Org,
            },
            kind: match grant.kind {
                projection::CredentialKind::ApiKey => runtime::TenantCredentialKind::ApiKey,
                projection::CredentialKind::Oauth => runtime::TenantCredentialKind::Oauth,
            },
        })
        .collect();
    let gateway_access = if projects.catalog_state == CatalogState::GatewayKey {
        projection::AccessLevel::Level(projection::AccessName::Apikey)
    } else {
        credentials.access_for("mastra-gateway")
    };
    let mut provider_access = runtime::unavailable_default_provider_access();
    provider_access.push(runtime::ProviderAccessFact {
        provider: "mastra".to_owned(),
        access: factory_models_route::provider_access_value(gateway_access),
    });

    let source = match runtime::build_projection_input(
        runtime::CatalogProfile::TenantFallbackV1,
        runtime::ProjectionFacts {
            provider_access,
            tenant_credentials: Some(tenant_credentials),
            custom_providers: custom_provider_facts(custom_providers),
        },
    ) {
        Ok(source) => source,
        Err(_) => {
            return Err(native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "model_catalog_unavailable"}),
                headers,
            ));
        }
    };

    // Candidate rows carry the typed-only key facts; the environment check matches the dist
    // `process.env[name]` truthiness used for `source: "env"` (`provider-credentials.js`).
    let models: Vec<Value> = source
        .models
        .iter()
        .map(|model| {
            json!({
                "provider": model.provider,
                "apiKeyEnvVar": model.api_key_env_var,
                "hasApiKey": model.has_api_key,
                "environmentKeyPresent": env_key_present(model.api_key_env_var.as_deref()),
            })
        })
        .collect();
    let tenant_status: Vec<Value> = credentials
        .status
        .iter()
        .map(|status| {
            json!({
                "provider": status.provider,
                "scope": match status.scope {
                    projection::CredentialScope::User => "user",
                    projection::CredentialScope::Org => "org",
                },
                "credentialType": match status.kind {
                    Some(projection::CredentialKind::Oauth) => "oauth",
                    _ => "api_key",
                },
                "refreshFailed": status.refresh_failed,
            })
        })
        .collect();
    let input = json!({
        "models": models,
        "tenantCredentials": tenant_status,
        "deploymentProviders": [],
        "customProviders": custom_provider_descriptors(custom_providers),
        "listCustomProvidersFails": false,
        "connectWithMastraAccount": false,
        "serverGatewayKey": projects.catalog_state == CatalogState::GatewayKey,
    });
    let input: factory_provider_config::ProviderProjectionInput =
        match serde_json::from_value(input) {
            Ok(input) => input,
            Err(_) => return Err(factory_model_catalog::unavailable(headers)),
        };
    factory_provider_config::project(&input)
        .map_err(|_| factory_model_catalog::unavailable(headers))
}

fn env_key_present(name: Option<&str>) -> bool {
    name.filter(|name| !name.is_empty())
        .is_some_and(|name| std::env::var(name).is_ok_and(|value| !value.is_empty()))
}

fn custom_provider_facts(custom: &Value) -> Vec<runtime::CustomProviderModelFacts> {
    custom
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|provider| {
            let provider_id = provider.get("id")?.as_str()?.to_owned();
            let user_id = provider
                .get("userId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let models = provider
                .get("models")?
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            Some(runtime::CustomProviderModelFacts {
                provider_id,
                user_id,
                models,
            })
        })
        .collect()
}

fn custom_provider_descriptors(custom: &Value) -> Vec<Value> {
    custom
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|provider| {
            let provider_id = provider.get("id")?.as_str()?;
            let scope = match provider.get("scope").and_then(Value::as_str)? {
                scope @ ("user" | "org") => scope,
                _ => return None,
            };
            Some(json!({"providerId": provider_id, "scope": scope}))
        })
        .collect()
}
