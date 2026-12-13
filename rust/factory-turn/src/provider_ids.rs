pub const KIMI_CODING_CREDENTIAL_ID: &str = "kimi-for-coding";
pub const KIMI_CODING_PROVIDER_ID: &str = "kimi-code-plan-cn";
pub const MASTRA_GATEWAY_PROVIDER: &str = "mastra-gateway";

pub fn normalize_legacy_provider_id(provider_id: &str) -> &str {
    if provider_id == KIMI_CODING_CREDENTIAL_ID {
        KIMI_CODING_PROVIDER_ID
    } else {
        provider_id
    }
}

pub fn get_credential_provider_id(provider_id: &str) -> &str {
    match provider_id {
        "openai" => "openai-codex",
        KIMI_CODING_PROVIDER_ID => KIMI_CODING_CREDENTIAL_ID,
        other => other,
    }
}

pub fn get_auth_provider_id(provider: &str) -> &str {
    if provider == "mastra" {
        MASTRA_GATEWAY_PROVIDER
    } else {
        get_credential_provider_id(provider)
    }
}

fn web_oauth_subscription(provider: &str) -> Option<&'static str> {
    match provider {
        "anthropic" => Some("Claude Pro/Max"),
        "openai" => Some("ChatGPT Plus/Pro"),
        "github-copilot" => Some("GitHub Copilot"),
        "xai" => Some("SuperGrok/X Premium+"),
        _ => None,
    }
}

pub fn credential_label(provider: &str, credential_type: &str) -> Option<String> {
    if credential_type == "api_key" {
        Some(format!("{} API key", provider_display_name(provider)))
    } else {
        web_oauth_subscription(provider).map(str::to_owned)
    }
}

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
