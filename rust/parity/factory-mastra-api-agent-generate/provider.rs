//! Provider dispatch: loopback-only base URLs and the upstream HTTP call, through Rig's transport.
use std::collections::BTreeMap;

use factory_turn::FactoryError;
use factory_turn::provider::WireRequest;
use factory_turn::rig_http::{RawReply, RigHttp};
use serde_json::Value;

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

    pub(super) fn api_key(self) -> String {
        let key_var = match self {
            Self::OpenAi => "OPENAI_API_KEY",
            Self::Anthropic => "ANTHROPIC_API_KEY",
        };
        std::env::var(key_var).unwrap_or_default()
    }
}

/// The OpenAI Responses request for `body`, carrying OpenAI's auth headers.
pub(super) fn openai_responses_wire(body: Value) -> WireRequest {
    WireRequest {
        path: "/v1/responses".to_owned(),
        headers: BTreeMap::from([
            (
                "authorization".to_owned(),
                format!("Bearer {}", Provider::OpenAi.api_key()),
            ),
            ("content-type".to_owned(), "application/json".to_owned()),
        ]),
        body,
    }
}

/// POSTs a Responses body built by the structured-output path, with OpenAI's auth headers.
pub(in super::super) async fn post_responses(
    provider_body: Value,
) -> Option<Result<RawReply, FactoryError>> {
    let mut wire = openai_responses_wire(provider_body);
    post_provider(Provider::OpenAi, &mut wire).await
}

/// Sends `wire` to the provider's configured base URL. `None` when that base is not a loopback
/// http URL: the request then belongs to the original, which the caller proxies.
pub(super) async fn post_provider(
    provider: Provider,
    wire: &mut WireRequest,
) -> Option<Result<RawReply, FactoryError>> {
    let base = provider_base(&std::env::var(provider.base_var()).unwrap_or_default())?;
    // The configured base already names the API version root (`.../v1`); Rig's wire paths
    // carry that `/v1` themselves, so the root-relative path drops it.
    if let Some(rest) = wire.path.strip_prefix("/v1").map(str::to_owned) {
        wire.path = rest;
    }
    let http = match RigHttp::new(base) {
        Ok(http) => http,
        Err(error) => return Some(Err(error)),
    };
    Some(http.send_raw(wire).await)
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
