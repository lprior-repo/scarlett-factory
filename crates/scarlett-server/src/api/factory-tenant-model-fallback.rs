use super::factory_model_projection::get_auth_provider_id;

pub(super) const BUILD_MODE_MODEL: &str = "openai/gpt-5.6-sol";

const PROVIDER_DEFAULT_MODELS: &[(&str, &str)] = &[
    ("anthropic", "anthropic/claude-fable-5"),
    ("openai-codex", BUILD_MODE_MODEL),
    ("github-copilot", "github-copilot/gpt-4.1"),
    ("kimi-for-coding", "kimi-code-plan-cn/kimi-for-coding"),
    ("xai", "xai/grok-4.5"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FreshCredentials<'a> {
    pub available_provider_ids: &'a [&'a str],
    pub deployment_provider_allowlist: &'a [&'a str],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialState<'a> {
    #[cfg(test)]
    Unregistered,
    Fresh(FreshCredentials<'a>),
    #[cfg(test)]
    RefreshError,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution<'a> {
    #[cfg(test)]
    Unregistered,
    #[cfg(test)]
    RefreshError,
    CurrentModelUsable,
    ProviderDefault(&'a str),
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

#[must_use]
pub fn resolve_tenant_provider_default_model(
    credential_state: CredentialState<'_>,
    current_model_id: Option<&str>,
) -> Resolution<'static> {
    #[cfg_attr(
        not(test),
        expect(
            clippy::infallible_destructuring_match,
            reason = "test builds have more states"
        )
    )]
    let credentials = match credential_state {
        #[cfg(test)]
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

    Resolution::NoConnectedProviderDefault
}

#[must_use]
pub fn default_candidate<'a>(
    credential_state: CredentialState<'_>,
    mode_model_id: Option<&'a str>,
) -> Option<&'a str> {
    match resolve_tenant_provider_default_model(credential_state, mode_model_id) {
        Resolution::ProviderDefault(model_id) => Some(model_id),
        _ => mode_model_id,
    }
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;
}
