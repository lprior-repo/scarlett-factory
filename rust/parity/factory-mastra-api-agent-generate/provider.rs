//! Provider dispatch: loopback-only base URLs and the upstream HTTP call, through Rig's transport.
use std::{collections::BTreeMap, sync::LazyLock};

use factory_turn::FactoryError;
use factory_turn::provider::WireRequest;
use factory_turn::rig_http::{RawReply, RigHttp};
use serde_json::Value;

const MASTRA_USER_AGENT: &str = "mastra/1.87.0-alpha.12";

// Use the replaced Node runtime's major without requiring Node on the native server.
static NODE_MAJOR: LazyLock<u16> = LazyLock::new(|| {
    std::env::var("SCARLETT_MASTRA_NODE_MAJOR")
        .ok()
        .and_then(|major| major.parse().ok())
        .unwrap_or(24)
});

#[derive(Clone, Copy)]
pub(super) enum Provider {
    OpenAi,
    Anthropic,
}

impl Provider {
    fn base_var(self) -> &'static str {
        match self {
            Self::OpenAi => "OPENAI_BASE_URL",
            Self::Anthropic => "ANTHROPIC_BASE_URL",
        }
    }

    fn user_agent(self) -> String {
        let node = *NODE_MAJOR;
        match self {
            Self::OpenAi => format!(
                "{MASTRA_USER_AGENT} ai-sdk-openai/4.0.106 ai-sdk-provider-utils/5.0.81 node.js/{node}"
            ),
            Self::Anthropic => format!(
                "{MASTRA_USER_AGENT} ai-sdk/anthropic/3.0.137 ai-sdk/provider-utils/4.0.67 runtime/node.js/{node}"
            ),
        }
    }

    pub(super) fn api_key(self) -> String {
        let key_var = match self {
            Self::OpenAi => "OPENAI_API_KEY",
            Self::Anthropic => "ANTHROPIC_API_KEY",
        };
        std::env::var(key_var).unwrap_or_default()
    }

    fn configured_base(self) -> Option<String> {
        provider_base(&std::env::var(self.base_var()).unwrap_or_default())
    }

    pub(super) fn reachable(self) -> bool {
        self.configured_base().is_some()
    }
}

/// POSTs a Responses body built by the structured-output path, with OpenAI's auth headers.
pub(in super::super) async fn post_responses(
    provider_body: Value,
) -> Option<Result<RawReply, FactoryError>> {
    let mut wire = openai_responses_wire(provider_body);
    Some(match provider_http(Provider::OpenAi, &mut wire)? {
        Ok(http) => http.send_raw(&wire).await,
        Err(error) => Err(error),
    })
}

/// Wraps a Responses body whose inputs have already been prepared by the caller.
pub(super) fn openai_responses_wire(provider_body: Value) -> WireRequest {
    WireRequest {
        path: "/v1/responses".to_owned(),
        headers: BTreeMap::from([
            (
                "authorization".to_owned(),
                format!("Bearer {}", Provider::OpenAi.api_key()),
            ),
            ("content-type".to_owned(), "application/json".to_owned()),
        ]),
        body: provider_body,
    }
}

/// Prepares the configured loopback transport and makes the wire path relative to its API root.
/// `None` means the caller should proxy the request to the original instead.
pub(super) fn provider_http(
    provider: Provider,
    wire: &mut WireRequest,
) -> Option<Result<RigHttp, FactoryError>> {
    let base = provider.configured_base()?;
    wire.headers
        .insert("user-agent".to_owned(), provider.user_agent());
    // The configured base already names the API version root (`.../v1`); Rig's wire paths
    // carry that `/v1` themselves, so the root-relative path drops it.
    if let Some(rest) = wire.path.strip_prefix("/v1").map(str::to_owned) {
        wire.path = rest;
    }
    Some(RigHttp::new(base))
}

pub(super) fn provider_base(base: &str) -> Option<String> {
    let url = reqwest::Url::parse(base).ok()?;
    let host = url.host_str()?;
    if !url.scheme().eq_ignore_ascii_case("http") || !matches!(host, "127.0.0.1" | "::1") {
        return None;
    }
    Some(base.trim_end_matches('/').to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_loopback_provider_base() {
        assert_eq!(provider_base("https://api.openai.com/v1"), None);
    }
}
