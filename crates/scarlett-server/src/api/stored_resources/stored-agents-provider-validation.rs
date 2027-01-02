use std::sync::LazyLock;

use serde_json::{Value, json};
use sqlx::PgPool;

use scarlett_runtime::turn::rig_boundary::ChatProvider;

use super::super::contract::agent_api::stored_scope::StoredScope;

/// Providers the local user can reach without a row in the custom provider
/// tables and that neither `scarlett_core::catalog::registry_entry` nor
/// `ChatProvider::from_id` knows: deployment gateways routed via tenant
/// credentials, OAuth-only subscription providers, and the platform's own
/// hosted providers.
static EXTRA_PROVIDERS: [&str; 7] = [
    // Deployment gateways (`is_deployment_provider`), absent from the catalog.
    "amazon-bedrock",
    "google-vertex",
    // OAuth-only subscription providers with no catalog-resolvable credential.
    "github-copilot",
    "openai-codex",
    "kimi-for-coding",
    // The platform's own hosted providers, no models.dev entry.
    "scarlett",
    "scarlettcode",
];

static BUILT_IN_PROVIDERS: LazyLock<Option<Vec<String>>> = LazyLock::new(|| {
    scarlett_core::catalog::providers().map(|providers| {
        let mut known: Vec<String> = providers
            .keys()
            .filter(|provider| scarlett_core::catalog::provider(provider).is_some())
            .cloned()
            .collect();
        known.extend(
            EXTRA_PROVIDERS
                .iter()
                .map(|provider| (*provider).to_owned()),
        );
        known
    })
});

fn split_nested_provider(provider: &str) -> Option<&str> {
    provider.split_once('/').map(|(_, nested)| nested)
}

async fn custom_provider_exists(
    pool: &PgPool,
    scope: &StoredScope,
    provider: &str,
) -> Result<bool, sqlx::Error> {
    let nested = split_nested_provider(provider);
    let user: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM user_custom_providers \
         WHERE org_id = $1 AND user_id = $2 AND provider_id = ANY($3))",
    )
    .bind(scope.org_id())
    .bind(scope.user_id())
    .bind([provider, nested.unwrap_or(provider)])
    .fetch_one(pool)
    .await?;
    if user {
        return Ok(true);
    }
    let org: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM custom_providers \
         WHERE org_id = $1 AND provider_id = ANY($2))",
    )
    .bind(scope.org_id())
    .bind([provider, nested.unwrap_or(provider)])
    .fetch_one(pool)
    .await?;
    Ok(org)
}

/// Checks one provider id against the built-in catalog, the chat-provider
/// boundary, and the owner's configured custom providers. `Ok(false)` means
/// the provider is unknown.
pub(super) async fn provider_known(
    pool: &PgPool,
    scope: &StoredScope,
    provider: &str,
) -> Result<bool, sqlx::Error> {
    if provider.is_empty()
        || scarlett_core::catalog::registry_entry(provider).is_some()
        || ChatProvider::from_id(provider).is_some()
    {
        return Ok(true);
    }
    match BUILT_IN_PROVIDERS.as_ref() {
        // Without a readable catalog every provider id is accepted.
        None => Ok(true),
        Some(providers) if providers.iter().any(|known| known == provider) => Ok(true),
        Some(_) => custom_provider_exists(pool, scope, provider).await,
    }
}

fn model_providers(value: &Value, providers: &mut Vec<String>) {
    if let Some(map) = value.as_object()
        && let Some(provider) = map.get("provider").and_then(Value::as_str)
    {
        providers.push(provider.to_owned());
    }
    match value {
        Value::Array(variants) => {
            for variant in variants {
                if let Some(nested) = variant.get("value") {
                    model_providers(nested, providers);
                }
            }
        }
        Value::Object(_) => {
            if let Some(list) = value.get("modelList").and_then(Value::as_array) {
                for entry in list {
                    if let Some(provider) = entry.get("provider").and_then(Value::as_str) {
                        providers.push(provider.to_owned());
                    }
                }
            }
        }
        _ => {}
    }
}

pub(crate) async fn model_provider_issues(
    pool: &PgPool,
    scope: &StoredScope,
    body: &Value,
) -> Result<Vec<Value>, sqlx::Error> {
    let mut providers = Vec::new();
    model_providers(body.get("model").unwrap_or(&Value::Null), &mut providers);
    model_providers(
        body.get("modelList").unwrap_or(&Value::Null),
        &mut providers,
    );
    providers.dedup();
    let mut issues = Vec::new();
    for provider in providers {
        if !provider_known(pool, scope, &provider).await? {
            issues.push(json!({
                "field": "model.provider",
                "message": format!(
                    "Unknown model provider \"{provider}\". Use a built-in provider, a configured gateway, or add a custom provider first."
                ),
            }));
        }
    }
    Ok(issues)
}
