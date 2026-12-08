//! Provider ids and credential labels. Port of `getAuthProviderId`, `credentialLabel`,
//! `WEB_OAUTH_PROVIDERS` (subscription names) and `providerDisplayName` from
//! `routes/provider-credentials.js` and `@mastra/factory-contract`. Mirrors the subset
//! of `rust/factory-turn/src/provider_ids.rs` that the model catalog reads.

/// The stored credential id of Mastra Gateway.
const MASTRA_GATEWAY_PROVIDER: &str = "mastra-gateway";
const KIMI_CODING_CREDENTIAL_ID: &str = "kimi-for-coding";
const KIMI_CODING_PROVIDER_ID: &str = "kimi-code-plan-cn";

/// The id a provider's credential is stored under: OpenAI's OAuth credential lives
/// under `openai-codex`, Kimi's under `kimi-for-coding`, Mastra's catalog provider
/// `mastra` is billed through `mastra-gateway`.
pub fn get_auth_provider_id(provider: &str) -> &str {
    match provider {
        "mastra" => MASTRA_GATEWAY_PROVIDER,
        "openai" => "openai-codex",
        KIMI_CODING_PROVIDER_ID => KIMI_CODING_CREDENTIAL_ID,
        other => other,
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

/// `credentialLabel`: an API key is labelled `<name> API key`; any other credential
/// by its subscription name, when the provider has one.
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
