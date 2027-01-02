use std::sync::Arc;

use axum::{
    Extension,
    extract::Request,
    http::{Method, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use super::{
    CustomProviders, ProjectReads, factory_health, factory_model_projection as projection,
    factory_model_projection::CredentialScope,
    factory_model_reasoning, factory_projects, factory_request_gate,
    factory_tenant_model_fallback::{
        BUILD_MODE_MODEL, CredentialState, FreshCredentials, default_candidate,
    },
    native_json,
};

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
    Extension(registry): Extension<Arc<super::factory_scarlett_api_agent_controller::Registry>>,
    request: Request,
) -> Response {
    let params: super::QueryPairs<'_> =
        form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes()).collect();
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

    let (scopes, scoped) = if let Some((policy, _)) = &session {
        let scope = match policy.scope() {
            scarlett_core::contracts::model_selection::CredentialScope::Factory => {
                CredentialScope::Org
            }
            scarlett_core::contracts::model_selection::CredentialScope::User => {
                CredentialScope::User
            }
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
        (vec![project_scope(&project)], true)
    } else {
        (vec![CredentialScope::User, CredentialScope::Org], false)
    };

    if projects.native_features
        && !projects.cold_model_catalog
        && !projects.catalog_state.serves_models()
    {
        return super::factory_model_catalog::unavailable(headers);
    }
    let user = session.as_ref().map_or(LOCAL, |(policy, _)| policy.owner());
    let (models, providers) = match available_models(&domain, user, &scopes).await {
        Ok(catalog) => catalog,
        Err(status) => {
            return native_json(
                status,
                json!({"error": "model_catalog_unavailable"}),
                headers,
            );
        }
    };
    let fallback = if scoped {
        let providers: Vec<_> = providers.iter().map(String::as_str).collect();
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

pub(super) async fn eligible_chat_model(
    domain: &CustomProviders,
    pool: &PgPool,
    org: &str,
    project: Uuid,
    user: &str,
    provider: &str,
    model: &str,
) -> Result<bool, StatusCode> {
    let model_scope = sqlx::query_scalar::<_, String>(
        "SELECT model_scope FROM factory_projects WHERE org_id=$1 AND id=$2",
    )
    .bind(org)
    .bind(project)
    .fetch_optional(pool)
    .await
    .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?
    .ok_or(StatusCode::NOT_FOUND)?;
    let scopes = if model_scope == "user" {
        vec![CredentialScope::User]
    } else {
        vec![CredentialScope::User, CredentialScope::Org]
    };
    let (models, _) = available_models(domain, user, &scopes).await?;
    let id = format!("{provider}/{model}");
    Ok(models.iter().any(|candidate| {
        candidate["id"] == id && candidate["chatSupported"] == Value::Bool(true)
    }))
}

async fn available_models(
    domain: &CustomProviders,
    user: &str,
    scopes: &[CredentialScope],
) -> Result<(Vec<Value>, Vec<String>), StatusCode> {
    let scope = match scopes {
        [scope] => Some(*scope),
        _ => None,
    };
    let (credentials, custom_providers) = domain
        .model_catalog_data_read(user, scope)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let providers = credentials
        .status
        .iter()
        .filter(|record| scopes.contains(&record.scope))
        .map(|record| record.provider.clone())
        .collect();
    let grants: Vec<_> = credentials
        .grants
        .into_iter()
        .filter(|grant| scopes.contains(&grant.scope))
        .collect();
    let mut builtins = Vec::new();
    let mut provider_access = Vec::new();
    for provider in scarlett_core::catalog::providers()
        .into_iter()
        .flat_map(|all| all.keys())
    {
        let Some(grant) = grants
            .iter()
            .find(|grant| grant.provider == projection::get_auth_provider_id(provider))
        else {
            continue;
        };
        let Some(entry) = scarlett_core::catalog::provider(provider) else {
            continue;
        };
        let access = match grant.kind {
            projection::CredentialKind::ApiKey => projection::AccessName::Apikey,
            projection::CredentialKind::Oauth => projection::AccessName::Oauth,
        };
        provider_access.push(projection::ProviderAccess {
            provider: provider.clone(),
            access: projection::AccessLevel::Level(access),
        });
        for name in entry["models"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            builtins.push(projection::CatalogModel {
                id: Some(format!("{provider}/{name}")),
                provider: provider.clone(),
                model_name: Some(name.to_owned()),
                release_date: entry["modelReleaseDates"][name].as_str().map(str::to_owned),
            });
        }
    }
    let models = projected_models(projection::ProjectionInput {
        models: builtins,
        provider_access,
        tenant_credentials: Some(grants),
        custom_providers: custom_provider_facts(custom_providers, scopes),
    })
    .ok_or(StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok((models, providers))
}

fn cold_models() -> Option<Vec<Value>> {
    projected_models(projection::ProjectionInput {
        models: Vec::new(),
        provider_access: Vec::new(),
        tenant_credentials: None,
        custom_providers: Vec::new(),
    })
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
            let callable = !super::factory_custom_providers::hosted_on_platform();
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
                callable,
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
