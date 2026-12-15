use std::sync::Arc;

use axum::{
    Extension,
    extract::Request,
    http::{Method, StatusCode},
    response::Response,
};
use serde_json::{Value, json};

use super::{
    CustomProviders, ProjectReads, factory_controller_catalog_runtime as runtime, factory_health,
    factory_model_projection as projection,
    factory_model_projection::CredentialScope,
    factory_model_reasoning, factory_projects, factory_request_gate,
    factory_tenant_model_fallback::{
        BUILD_MODE_MODEL, CredentialState, FreshCredentials, default_candidate,
    },
    native_json,
};
use crate::catalog_environment::CatalogState;

const LOCAL: &str = "local";

fn project_scope(project: &Value) -> CredentialScope {
    if project["project"]["modelScope"] == "user" {
        CredentialScope::User
    } else {
        CredentialScope::Org
    }
}

#[tracing::instrument(skip_all)]
pub(super) async fn models(
    Extension(domain): Extension<Arc<CustomProviders>>,
    Extension(projects): Extension<ProjectReads>,
    Extension(registry): Extension<Arc<super::factory_mastra_api_agent_controller::Registry>>,
    request: Request,
) -> Response {
    let params: super::QueryPairs<'_> =
        form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes()).collect();
    let memory_settings = request.uri().path() == "/web/config/om";
    let session_requested = params
        .iter()
        .any(|(key, _)| matches!(key.as_ref(), "resourceId" | "threadId" | "sessionId"));
    if !session_requested && request.method() == Method::OPTIONS {
        return factory_health::options(request.headers());
    }
    if request.method() != Method::GET {
        return super::factory_route_registry::not_found(request.headers());
    }
    let headers = request.headers();
    let local = factory_request_gate::local_request(&request);
    let session = if session_requested {
        match super::factory_model_catalog::session_policy(
            &projects, &registry, local, headers, &params,
        )
        .await
        {
            Ok(policy) => Some(policy),
            Err(response) => return response,
        }
    } else {
        None
    };
    let scope_param = params
        .iter()
        .find(|(key, _)| session.is_none() && key.as_ref() == "scope")
        .map(|(_, value)| value.as_ref());
    if scope_param.is_some_and(|scope| scope != "user" && scope != "org") {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error": "invalid_model_scope"}),
            headers,
        );
    }
    if !local {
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
        .map(|(_, value)| value.as_ref())
        .filter(|factory_id| !factory_id.is_empty());

    let mut factory_default = None;
    let (scopes, scoped) = if let Some((policy, _)) = &session {
        let scope = match policy.scope() {
            mastra_contracts::model_selection::CredentialScope::Factory => CredentialScope::Org,
            mastra_contracts::model_selection::CredentialScope::User => CredentialScope::User,
        };
        (vec![scope], false)
    } else if let Some(scope) = scope_param {
        (
            vec![if scope == "user" {
                CredentialScope::User
            } else {
                CredentialScope::Org
            }],
            true,
        )
    } else if let Some(factory_id) = factory_id {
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
        factory_default = project["project"]["defaultModelId"]
            .as_str()
            .map(str::to_owned);
        (vec![project_scope(&project)], true)
    } else {
        (vec![CredentialScope::User, CredentialScope::Org], false)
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
    let user = session.as_ref().map_or(LOCAL, |(policy, _)| policy.owner());
    let scope = match scopes.as_slice() {
        [scope] => Some(*scope),
        _ => None,
    };
    let (credentials, custom_providers) = match domain.model_catalog_data(user, scope).await {
        Ok(data) => data,
        Err(_) => {
            return native_json(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"error": "model_catalog_unavailable"}),
                headers,
            );
        }
    };
    let mut provider_access = runtime::unavailable_default_provider_access();
    let gateway_access = if projects.catalog_state == CatalogState::GatewayKey {
        projection::AccessLevel::Level(projection::AccessName::Apikey)
    } else {
        credentials.access_for("mastra-gateway", &scopes)
    };
    let fallback = if scoped {
        let providers: Vec<_> = credentials
            .status
            .iter()
            .filter(|record| scopes.contains(&record.scope))
            .map(|record| record.provider.as_str())
            .collect();
        default_candidate(
            CredentialState::Fresh(FreshCredentials {
                available_provider_ids: &providers,
                deployment_provider_allowlist: &[],
            }),
            Some(BUILD_MODE_MODEL),
        )
    } else {
        None
    };
    provider_access.push(projection::ProviderAccess {
        provider: "mastra".to_owned(),
        access: gateway_access,
    });

    let models = match runtime::build_projection_input(
        runtime::CatalogProfile::TenantFallbackV1,
        runtime::ProjectionFacts {
            provider_access,
            tenant_credentials: Some(
                credentials
                    .grants
                    .into_iter()
                    .filter(|grant| scopes.contains(&grant.scope))
                    .collect(),
            ),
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
    if memory_settings {
        use mastra_memory::om::config::{StoredOmRecord, read_stored_om_config};
        use mastra_memory::om::config_routes::MEMORY_SETTINGS_UNAVAILABLE_MESSAGE;
        let owner = factory_id.map(|id| format!("factory-project:{id}"));
        let unavailable = || {
            native_json(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"error":"memory_settings_unavailable", "message":MEMORY_SETTINGS_UNAVAILABLE_MESSAGE}),
                headers,
            )
        };
        let Ok(record) = mastra_pg::memory_settings::get_record(
            &projects.pool,
            LOCAL,
            owner.as_deref().unwrap_or(user),
        )
        .await
        else {
            return unavailable();
        };
        let (current, source) = if let Some((policy, metadata)) = &session {
            match metadata.as_ref().and_then(|m| m["currentModelId"].as_str()) {
                Some(id) if !id.is_empty() => (Some(id.to_owned()), "live-session"),
                _ => (
                    policy.default_model_id().map(str::to_owned),
                    "configured-default",
                ),
            }
        } else if factory_id.is_some() {
            (factory_default, "configured-default")
        } else {
            let Ok(defaults) =
                super::factory_personal_models::get(&projects.pool, LOCAL, user).await
            else {
                return unavailable();
            };
            (defaults.model_id, "configured-default")
        };
        let mut available: std::collections::HashSet<_> = models
            .iter()
            .filter(|model| model["hasApiKey"] == true)
            .filter_map(|model| model["provider"].as_str().map(str::to_owned))
            .collect();
        if available.contains("mastra") || crate::catalog_environment::server_gateway_key() {
            available.insert("mastra-gateway".to_owned());
        }
        let config = read_stored_om_config(
            &StoredOmRecord::from_json(record.as_ref()),
            current.as_deref(),
            source,
            &available,
        );
        return native_json(StatusCode::OK, json!({"config":config}), headers);
    }
    let body = if let Some((policy, metadata)) = session {
        policy.catalog(models, metadata.as_ref())
    } else if scoped {
        let fallback_model_id = fallback.filter(|id| models.iter().any(|model| model["id"] == *id));

        json!({"fallbackModelId": fallback_model_id, "models": models})
    } else {
        json!({"models": models})
    };
    native_json(StatusCode::OK, body, headers)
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

fn projected_models(input: projection::ProjectionInput) -> Option<Vec<Value>> {
    let reasoning = factory_model_reasoning::ReasoningRegistry::pinned().ok()?;
    projection::project_catalog(input, &reasoning).ok()
}

fn custom_provider_facts(
    providers: Vec<super::factory_catalog_custom_reads::ProviderInfo>,
    scopes: &[CredentialScope],
) -> Vec<projection::CustomProviderModels> {
    providers
        .into_iter()
        .filter_map(|provider| {
            let scope = custom_provider_scope(provider.scope, scopes)?;
            let models = provider
                .models
                .into_iter()
                .filter_map(|model| {
                    if let Value::String(id) = model {
                        Some(id)
                    } else {
                        None
                    }
                })
                .collect();
            Some(projection::CustomProviderModels {
                provider_id: provider.id,
                user_id: (scope == CredentialScope::User).then(|| LOCAL.to_owned()),
                models,
            })
        })
        .collect()
}

fn custom_provider_scope(
    scope: CredentialScope,
    scopes: &[CredentialScope],
) -> Option<CredentialScope> {
    scopes.contains(&scope).then_some(scope)
}

#[cfg(test)]
mod tests {
    use super::{CredentialScope, custom_provider_scope};
    use CredentialScope as Scope;

    #[test]
    fn custom_provider_scope_is_filtered_before_projection() {
        assert_eq!(
            custom_provider_scope(Scope::User, &[CredentialScope::User]),
            Some(CredentialScope::User)
        );
        assert_eq!(
            custom_provider_scope(Scope::Org, &[CredentialScope::User]),
            None
        );
    }
}
