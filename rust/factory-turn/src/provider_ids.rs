//! Provider and credential ids, and the label a credential is shown under.
//! Port of `normalizeLegacyProviderId` and `getCredentialProviderId` from
//! `@mastra/code-sdk/providers/model-ids`, `getAuthProviderId`,
//! `credentialLabel` and `WEB_OAUTH_PROVIDERS` from
//! `routes/provider-credentials.js`, and `providerDisplayName` from
//! `@mastra/factory-contract`.

use std::collections::BTreeSet;

/// The credential id Kimi Coding keys its stored credential under.
pub const KIMI_CODING_CREDENTIAL_ID: &str = "kimi-for-coding";
/// The catalog provider id of Kimi Coding.
pub const KIMI_CODING_PROVIDER_ID: &str = "kimi-code-plan-cn";
/// The stored credential id of Mastra Gateway.
pub const MASTRA_GATEWAY_PROVIDER: &str = "mastra-gateway";

/// The catalog id of Amazon Bedrock, a deployment model provider.
pub const AMAZON_BEDROCK_GATEWAY_ID: &str = "amazon-bedrock";
/// The catalog id of Google Vertex, a deployment model provider.
pub const GOOGLE_VERTEX_GATEWAY_ID: &str = "google-vertex";

/// Normalizes the operator's `deploymentModelProviders`, as `resolveDeploymentModelProviders`
/// does: trims, drops blanks and duplicates, and ignores ids outside the deployment allowlist.
/// An absent list resolves to the empty set, which fails closed.
pub fn resolve_deployment_model_providers(providers: &[&str]) -> BTreeSet<String> {
    providers
        .iter()
        .map(|raw| raw.trim())
        .filter(|id| *id == AMAZON_BEDROCK_GATEWAY_ID || *id == GOOGLE_VERTEX_GATEWAY_ID)
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod deployment_provider_tests {
    use super::*;

    #[test]
    fn absent_config_fails_closed() {
        assert!(resolve_deployment_model_providers(&[]).is_empty());
    }

    #[test]
    fn trims_dedups_and_drops_unknown_ids() {
        let resolved = resolve_deployment_model_providers(&[
            " google-vertex ",
            "amazon-bedrock",
            "openai",
            "",
            "google-vertex",
        ]);
        assert_eq!(
            resolved.into_iter().collect::<Vec<_>>(),
            ["amazon-bedrock", "google-vertex"]
        );
    }
}

/// Map a provider id saved by an older Mastra Code version to its current id.
pub fn normalize_legacy_provider_id(provider_id: &str) -> &str {
    if provider_id == KIMI_CODING_CREDENTIAL_ID {
        KIMI_CODING_PROVIDER_ID
    } else {
        provider_id
    }
}

/// The id a provider's credential is stored under. OpenAI's OAuth credential
/// lives under `openai-codex`, and Kimi's under `kimi-for-coding`.
pub fn get_credential_provider_id(provider_id: &str) -> &str {
    match provider_id {
        "openai" => "openai-codex",
        KIMI_CODING_PROVIDER_ID => KIMI_CODING_CREDENTIAL_ID,
        other => other,
    }
}

/// The stored credential id for a catalog provider. Mastra's catalog provider
/// `mastra` is billed through the `mastra-gateway` credential.
pub fn get_auth_provider_id(provider: &str) -> &str {
    if provider == "mastra" {
        MASTRA_GATEWAY_PROVIDER
    } else {
        get_credential_provider_id(provider)
    }
}

/// The subscription name a web-OAuth provider's credential is shown under.
fn web_oauth_subscription(provider: &str) -> Option<&'static str> {
    match provider {
        "anthropic" => Some("Claude Pro/Max"),
        "openai" => Some("ChatGPT Plus/Pro"),
        "github-copilot" => Some("GitHub Copilot"),
        "xai" => Some("SuperGrok/X Premium+"),
        _ => None,
    }
}

/// `credentialLabel`: an API key is labelled `<name> API key`; an OAuth
/// credential by its subscription name, when the provider has one.
pub fn credential_label(provider: &str, credential_type: &str) -> Option<String> {
    if credential_type == "api_key" {
        Some(format!("{} API key", provider_display_name(provider)))
    } else {
        web_oauth_subscription(provider).map(str::to_owned)
    }
}

/// `providerDisplayName`: a fixed name for known providers, otherwise each
/// dash-separated part with its first letter capitalised.
pub fn provider_display_name(provider: &str) -> String {
    match provider {
        "anthropic" => "Anthropic".to_owned(),
        "github-copilot" => "GitHub Copilot".to_owned(),
        "kimi-code-plan-cn" => "Kimi".to_owned(),
        "mastra" => "Mastra Gateway".to_owned(),
        "openai" | "openai-codex" => "OpenAI".to_owned(),
        "xai" => "xAI".to_owned(),
        other => other
            .split('-')
            .map(capitalize)
            .collect::<Vec<_>>()
            .join(" "),
    }
}

fn capitalize(part: &str) -> String {
    let mut chars = part.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}
