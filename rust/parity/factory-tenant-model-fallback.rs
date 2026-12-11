//! Pure port of the installed `@mastra/factory` tenant model fallback:
//! `dist/routes/tenant-credentials.js:193-204` and `dist/routes/config.js:1344-1352`.
//!
//! Inputs describe credential registration, a snapshot that the caller has already made fresh,
//! and the deployment credential allowlist. This module does not refresh OAuth, acquire credentials,
//! or perform HTTP or catalog I/O. A refresh failure is supplied as a boundary state so the config
//! route's catch-and-use-configured-model behavior can be represented without faking a refresh.
//!
//! `PROVIDER_DEFAULT_MODELS` below preserves the order exported by the installed
//! `@mastra/code-sdk/auth/storage` (`dist/auth/storage.js:35-41`).

use super::factory_model_projection::get_auth_provider_id;

/// Ordered verbatim from installed `@mastra/code-sdk/dist/auth/storage.js:35-41`.
const PROVIDER_DEFAULT_MODELS: &[(&str, &str)] = &[
    ("anthropic", "anthropic/claude-fable-5"),
    ("openai-codex", "openai/gpt-5.6-sol"),
    ("github-copilot", "github-copilot/gpt-4.1"),
    ("kimi-for-coding", "kimi-code-plan-cn/kimi-for-coding"),
    ("xai", "xai/grok-4.5"),
];

/// Credential identifiers already present in the fresh tenant snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FreshCredentials<'a> {
    pub available_provider_ids: &'a [&'a str],
    pub deployment_provider_allowlist: &'a [&'a str],
}

/// State supplied by the async credential-snapshot boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialState<'a> {
    Unregistered,
    Fresh(FreshCredentials<'a>),
    #[cfg(test)]
    RefreshError,
}

/// Why resolver logic did or did not select a tenant provider default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution<'a> {
    Unregistered,
    #[cfg(test)]
    RefreshError,
    CurrentModelUsable,
    ProviderDefault(&'a str),
    GatewayDefault(&'a str),
    NoConnectedProviderDefault,
}

fn usable_model(model_id: &str, credentials: FreshCredentials<'_>) -> bool {
    let provider = model_id.split('/').next().unwrap_or_default();
    credentials
        .available_provider_ids
        .contains(&get_auth_provider_id(provider))
        || credentials
            .deployment_provider_allowlist
            .contains(&provider)
}

/// Mirrors `resolveTenantProviderDefaultModel` after the caller has ensured its credential
/// snapshot is fresh. `RefreshError` is the injected outcome of that boundary, not a simulated
/// refresh; the HTTP wrapper below catches it and falls back to the configured mode model.
#[must_use]
pub fn resolve_tenant_provider_default_model(
    credential_state: CredentialState<'_>,
    current_model_id: Option<&str>,
) -> Resolution<'static> {
    let credentials = match credential_state {
        CredentialState::Unregistered => return Resolution::Unregistered,
        #[cfg(test)]
        CredentialState::RefreshError => return Resolution::RefreshError,
        CredentialState::Fresh(credentials) => credentials,
    };

    if current_model_id
        .is_some_and(|current| !current.is_empty() && usable_model(current, credentials))
    {
        return Resolution::CurrentModelUsable;
    }

    if let Some((_, model_id)) = PROVIDER_DEFAULT_MODELS
        .iter()
        .find(|(provider, _)| credentials.available_provider_ids.contains(provider))
    {
        return Resolution::ProviderDefault(model_id);
    }

    if credentials
        .available_provider_ids
        .contains(&"mastra-gateway")
    {
        return Resolution::GatewayDefault("mastra/anthropic/claude-opus-5.5");
    }

    Resolution::NoConnectedProviderDefault
}

/// `resolveTenantProviderDefaultModel(...) ?? modeModelId`, as `hydrateFactorySession` and the
/// HTTP config route apply it.
#[must_use]
pub fn default_candidate<'a>(
    credential_state: CredentialState<'_>,
    mode_model_id: Option<&'a str>,
) -> Option<&'a str> {
    match resolve_tenant_provider_default_model(credential_state, mode_model_id) {
        Resolution::ProviderDefault(model_id) | Resolution::GatewayDefault(model_id) => {
            Some(model_id)
        }
        _ => mode_model_id,
    }
}

/// Result of the HTTP config route's selection and exact catalog membership filter.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HttpFallback<'a> {
    /// Candidate after `resolver(...).catch(... ) ?? modeModelId`.
    pub candidate_model_id: Option<&'a str>,
    /// Candidate only when an exact `models.find(model.id === candidate)` succeeds.
    pub fallback_model_id: Option<&'a str>,
    pub resolution: Resolution<'a>,
}

/// Mirrors `config.js:1344-1352`. Catalog IDs are compared exactly; a selected ID absent from
/// the catalog becomes `fallback_model_id: None`, while the candidate remains observable.
#[cfg(test)]
#[must_use]
pub fn select_http_fallback<'a>(
    credential_state: CredentialState<'_>,
    mode_model_id: Option<&'a str>,
    catalog_model_ids: &[&str],
) -> HttpFallback<'a> {
    let resolution = resolve_tenant_provider_default_model(credential_state, mode_model_id);
    let candidate_model_id = default_candidate(credential_state, mode_model_id);
    let fallback_model_id =
        candidate_model_id.filter(|candidate| catalog_model_ids.contains(candidate));

    HttpFallback {
        candidate_model_id,
        fallback_model_id,
        resolution,
    }
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::{CredentialState, FreshCredentials, Resolution, select_http_fallback};

    #[derive(Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum State {
        Unregistered,
        Error,
        Fresh,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Case<'a> {
        name: &'a str,
        state: State,
        #[serde(borrow, default)]
        available: Vec<&'a str>,
        #[serde(borrow, default)]
        deployment: Vec<&'a str>,
        configured: Option<&'a str>,
        #[serde(borrow, default)]
        catalog: Vec<&'a str>,
        candidate: Option<&'a str>,
        fallback: Option<&'a str>,
        resolver_failed: bool,
    }

    #[test]
    fn tenant_model_fallback_matches_installed_resolver() {
        for line in include_str!("factory-tenant-model-fallback-original.jsonl").lines() {
            let case: Case<'_> =
                serde_json::from_str(line).expect("valid installed source receipt");
            let credentials = match case.state {
                State::Unregistered => CredentialState::Unregistered,
                State::Error => CredentialState::RefreshError,
                State::Fresh => CredentialState::Fresh(FreshCredentials {
                    available_provider_ids: &case.available,
                    deployment_provider_allowlist: &case.deployment,
                }),
            };
            let actual = select_http_fallback(credentials, case.configured, &case.catalog);
            assert_eq!(
                (
                    actual.candidate_model_id,
                    actual.fallback_model_id,
                    actual.resolution == Resolution::RefreshError
                ),
                (case.candidate, case.fallback, case.resolver_failed),
                "{}",
                case.name
            );
        }
    }
}
