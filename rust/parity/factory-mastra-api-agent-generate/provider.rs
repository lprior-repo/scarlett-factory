//! Provider dispatch: loopback-only base URLs and the upstream HTTP call.
use axum::http::header;
use serde_json::Value;

#[derive(Clone, Copy)]
pub(super) enum Provider {
    OpenAi,
    Anthropic,
}

impl Provider {
    /// Base-URL variable, API-key variable and request path for this provider.
    fn endpoint(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Provider::OpenAi => ("OPENAI_BASE_URL", "OPENAI_API_KEY", "/responses"),
            Provider::Anthropic => ("ANTHROPIC_BASE_URL", "ANTHROPIC_API_KEY", "/messages"),
        }
    }

    /// Whether the configured base URL is loopback, so the native path may call it.
    pub(super) fn reachable(self) -> bool {
        let (base_var, _, path) = self.endpoint();
        provider_url(&std::env::var(base_var).unwrap_or_default(), path).is_some()
    }
}

pub(in super::super) async fn post_responses(
    provider_body: &Value,
) -> Option<reqwest::Result<reqwest::Response>> {
    post_provider(Provider::OpenAi, provider_body).await
}

/// The user-agent the shipped Mastra app sends on every OpenAI Responses POST.
const OPENAI_USER_AGENT: &str =
    "mastra/1.87.0-alpha.12 ai-sdk-openai/4.0.106 ai-sdk-provider-utils/5.0.81 node.js/24";

pub(super) async fn post_provider(
    provider: Provider,
    provider_body: &Value,
) -> Option<reqwest::Result<reqwest::Response>> {
    let (base_var, key_var, path) = provider.endpoint();
    let url = provider_url(&std::env::var(base_var).unwrap_or_default(), path)?;
    let api_key = std::env::var(key_var).unwrap_or_default();
    let request = reqwest::Client::new()
        .post(url)
        .header(header::CONTENT_TYPE, "application/json");
    let request = match provider {
        Provider::OpenAi => request
            .bearer_auth(api_key)
            .header(header::USER_AGENT, OPENAI_USER_AGENT),
        Provider::Anthropic => request
            .header("x-api-key", api_key)
            .header("anthropic-version", "2023-06-01"),
    };
    Some(
        request
            .body(serde_json::to_vec(provider_body).unwrap_or_default())
            .send()
            .await,
    )
}

pub(super) fn provider_url(base: &str, path: &str) -> Option<String> {
    let url = reqwest::Url::parse(base).ok()?;
    let host = url.host_str()?;
    if !url.scheme().eq_ignore_ascii_case("http") || !matches!(host, "127.0.0.1" | "::1") {
        return None;
    }
    Some(format!("{}{path}", base.trim_end_matches('/')))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_loopback_provider_url() {
        assert_eq!(
            provider_url("https://api.openai.com/v1", "/responses"),
            None
        );
    }
}
