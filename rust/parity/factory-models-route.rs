//! Native Factory model catalog route for the loopback local-auth profile.
//!
//! The AgentController has no native Rust equivalent yet, so its model list is deliberately empty.
//! Tenant catalogs use the installed Mastra v1 OpenRouter snapshot; live gateway refresh is not
//! performed by this offline route.

use std::sync::Arc;

use axum::{
    Extension,
    extract::Request,
    http::{Method, StatusCode},
    response::Response,
};
use serde_json::{Value, json};

use super::{
    CustomProviders, ProjectReads, factory_catalog_routes::local_origin,
    factory_controller_catalog_runtime as runtime, factory_health,
    factory_model_projection as projection, factory_model_reasoning, factory_projects,
    local_auth_host, native_json,
};
use crate::catalog_environment::CatalogState;

const LOCAL: &str = "local";
const GATEWAY_FALLBACK_MODEL: &str = "mastra/anthropic/claude-opus-5.5";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModelScope {
    User,
    Org,
}

impl ModelScope {
    fn from_project(project: &Value) -> Self {
        if project
            .get("project")
            .and_then(|project| project.get("modelScope"))
            .and_then(Value::as_str)
            == Some("user")
        {
            Self::User
        } else {
            Self::Org
        }
    }

    fn projection_scope(self) -> projection::CredentialScope {
        match self {
            Self::User => projection::CredentialScope::User,
            Self::Org => projection::CredentialScope::Org,
        }
    }
}

#[tracing::instrument(skip_all)]
pub(super) async fn models(
    Extension(domain): Extension<Arc<CustomProviders>>,
    Extension(projects): Extension<ProjectReads>,
    request: Request,
) -> Response {
    if request.uri().query().is_some_and(|query| {
        form_urlencoded::parse(query.as_bytes())
            .any(|(key, _)| matches!(key.as_ref(), "resourceId" | "threadId" | "sessionId"))
    }) {
        return super::factory_model_catalog::handle(Extension(projects), request).await;
    }
    if request.method() == Method::OPTIONS {
        return factory_health::options(request.headers());
    }
    if request.method() != Method::GET {
        return super::factory_route_registry::not_found(request.headers());
    }
    let headers = request.headers();
    let params = match request.uri().query() {
        Some(query) => form_urlencoded::parse(query.as_bytes()).collect::<Vec<_>>(),
        None => Vec::new(),
    };
    // Present but empty `scope=` is invalid too (`routes/config.js` z.enum over `c.req.query("scope")`).
    let scope_param = params
        .iter()
        .find(|(key, _)| key.as_ref() == "scope")
        .map(|(_, value)| value.clone().into_owned());
    if scope_param
        .as_deref()
        .is_some_and(|scope| scope != "user" && scope != "org")
    {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "invalid_model_scope"}),
            headers,
        );
    }
    // A foreign Host or untrusted Origin is unauthenticated: the original skips every tenant step
    // and serves the bundled catalog (`local-auth.js` isLocalRequest).
    if !local_auth_host(&request) || !local_origin(headers) {
        let models = match cold_models() {
            Some(models) => models,
            None => {
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error": "model_catalog_unavailable"}),
                    headers,
                );
            }
        };
        return native_json(StatusCode::OK, json!({"models": models}), headers);
    }
    let factory_id = params
        .iter()
        .find(|(key, _)| key.as_ref() == "factoryId")
        .map(|(_, value)| value.clone().into_owned())
        .filter(|factory_id| !factory_id.is_empty());

    let (scopes, scoped) = if let Some(scope) = scope_param.as_deref() {
        (
            vec![if scope == "user" {
                ModelScope::User
            } else {
                ModelScope::Org
            }],
            true,
        )
    } else if let Some(factory_id) = factory_id.as_deref() {
        let project = match factory_projects::get(&projects.pool, LOCAL, factory_id).await {
            Ok(Some(project)) => project,
            Ok(None) => {
                return native_json(
                    StatusCode::NOT_FOUND,
                    json!({"error": "factory_project_not_found"}),
                    headers,
                );
            }
            Err(_) => {
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error": "factory_project_lookup_failed"}),
                    headers,
                );
            }
        };
        (vec![ModelScope::from_project(&project)], true)
    } else {
        (vec![ModelScope::User, ModelScope::Org], false)
    };

    if projects.catalog_state == CatalogState::GatewayV2NoKey {
        return native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": "Missing MASTRA_GATEWAY_API_KEY environment variable"}),
            headers,
        );
    }
    if projects.native_features
        && !projects.cold_model_catalog
        && !projects.catalog_state.serves_models()
    {
        return super::factory_model_catalog::unavailable(headers);
    }
    let (credentials, custom_providers) = match domain.model_catalog_data().await {
        Ok(data) => data,
        Err(_) => {
            return native_json(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"error": "model_catalog_unavailable"}),
                headers,
            );
        }
    };
    let tenant_credentials = credentials
        .grants
        .iter()
        .filter(|grant| {
            scopes
                .iter()
                .any(|scope| grant.scope == scope.projection_scope())
        })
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

    let mut provider_access = runtime::unavailable_default_provider_access();
    let gateway_access = if projects.catalog_state == CatalogState::GatewayKey {
        projection::AccessLevel::Level(projection::AccessName::Apikey)
    } else if scoped {
        match credentials.status.iter().find(|status| {
            status.provider == "mastra-gateway"
                && scopes
                    .iter()
                    .any(|scope| status.scope == scope.projection_scope())
        }) {
            Some(status) => match status.kind {
                Some(projection::CredentialKind::Oauth) => {
                    projection::AccessLevel::Level(projection::AccessName::Oauth)
                }
                Some(projection::CredentialKind::ApiKey)
                    if status.api_key_nonblank == Some(true) =>
                {
                    projection::AccessLevel::Level(projection::AccessName::Apikey)
                }
                _ => projection::AccessLevel::Denied(false),
            },
            None => projection::AccessLevel::Denied(false),
        }
    } else {
        credentials.access_for("mastra-gateway")
    };
    let gateway_has_access = matches!(gateway_access, projection::AccessLevel::Level(_))
        && projects.catalog_state != CatalogState::GatewayKey;
    provider_access.push(runtime::ProviderAccessFact {
        provider: "mastra".to_owned(),
        access: provider_access_value(gateway_access),
    });

    let models = match runtime::build_projection_input(
        runtime::CatalogProfile::TenantFallbackV1,
        runtime::ProjectionFacts {
            provider_access,
            tenant_credentials: Some(tenant_credentials),
            custom_providers: custom_provider_facts(custom_providers, &scopes),
        },
    )
    .ok()
    .and_then(projected_models)
    {
        Some(models) => models,
        None => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error": "model_catalog_unavailable"}),
                headers,
            );
        }
    };
    let fallback_model_id = if scoped && gateway_has_access {
        models
            .iter()
            .filter_map(|model| model.get("id").and_then(Value::as_str))
            .find(|id| *id == GATEWAY_FALLBACK_MODEL)
            .map(str::to_owned)
    } else {
        None
    };
    let body = if scoped {
        json!({"fallbackModelId": fallback_model_id, "models": models})
    } else {
        json!({"models": models})
    };
    native_json(StatusCode::OK, body, headers)
}

pub(super) fn provider_access_value(
    access: projection::AccessLevel,
) -> runtime::ProviderAccessValue {
    match access {
        projection::AccessLevel::Level(projection::AccessName::Apikey) => {
            runtime::ProviderAccessValue::Method(runtime::ProviderAccessMethod::ApiKey)
        }
        projection::AccessLevel::Level(projection::AccessName::Oauth) => {
            runtime::ProviderAccessValue::Method(runtime::ProviderAccessMethod::Oauth)
        }
        projection::AccessLevel::Denied(value) => runtime::ProviderAccessValue::Denied(value),
    }
}

fn cold_models() -> Option<Vec<Value>> {
    runtime::build_projection_input(
        runtime::CatalogProfile::ColdOrdinaryOffline,
        runtime::ProjectionFacts {
            provider_access: runtime::unavailable_default_provider_access(),
            tenant_credentials: None,
            custom_providers: Vec::new(),
        },
    )
    .ok()
    .and_then(projected_models)
}

fn projected_models(input: runtime::ProjectionInputSource) -> Option<Vec<Value>> {
    let input = serde_json::from_value(input.to_value().ok()?).ok()?;
    let reasoning = factory_model_reasoning::ReasoningRegistry::pinned().ok()?;
    projection::project_catalog(input, &reasoning).ok()
}

fn custom_provider_facts(
    value: Value,
    scopes: &[ModelScope],
) -> Vec<runtime::CustomProviderModelFacts> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|provider| {
            let scope = match provider.get("scope").and_then(Value::as_str) {
                Some("user") if scopes.contains(&ModelScope::User) => ModelScope::User,
                Some("org") if scopes.contains(&ModelScope::Org) => ModelScope::Org,
                _ => return None,
            };
            let provider_id = provider.get("id")?.as_str()?.to_owned();
            let models = provider
                .get("models")?
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            Some(runtime::CustomProviderModelFacts {
                provider_id,
                user_id: (scope == ModelScope::User).then(|| LOCAL.to_owned()),
                models,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{ModelScope, custom_provider_facts};
    use serde_json::json;

    #[test]
    fn custom_provider_scope_is_filtered_before_projection() {
        let providers = json!([
            {"id":"user-provider","scope":"user","models":["user-model"]},
            {"id":"org-provider","scope":"org","models":["org-model"]}
        ]);
        assert_eq!(
            custom_provider_facts(providers, &[ModelScope::User])
                .iter()
                .map(|provider| provider.provider_id.as_str())
                .collect::<Vec<_>>(),
            ["user-provider"]
        );
    }
}
