//! OpenAI and Anthropic API roots, authentication headers, and dispatch through Rig.
use std::{collections::BTreeMap, sync::LazyLock};

use factory_turn::FactoryError;
use factory_turn::provider::WireRequest;
use factory_turn::rig_http::{RawReply, RigHttp};
use factory_turn::turn_wire::WireKind;
use serde_json::Value;

use super::super::factory_mastra_api_agents::models_dev_provider;

const MASTRA_USER_AGENT: &str = "mastra/1.87.0-alpha.12";

// Use the replaced Node runtime's major without requiring Node on the native server.
static NODE_MAJOR: LazyLock<u16> = LazyLock::new(|| {
    std::env::var("SCARLETT_MASTRA_NODE_MAJOR")
        .ok()
        .and_then(|major| major.parse().ok())
        .unwrap_or(24)
});

pub(super) trait WireEndpoint {
    fn base_var(self) -> &'static str;
    fn default_base(self) -> &'static str;
    fn user_agent(self) -> String;
    fn api_key(self) -> String;
    fn configured_base(self) -> Result<String, FactoryError>;
    fn normalize_override(self, base: String) -> Option<String>;
}

impl WireEndpoint for WireKind {
    fn base_var(self) -> &'static str {
        match self {
            Self::OpenAi => "OPENAI_BASE_URL",
            Self::Anthropic => "ANTHROPIC_BASE_URL",
        }
    }

    fn default_base(self) -> &'static str {
        match self {
            Self::OpenAi => "https://api.openai.com/v1",
            Self::Anthropic => "https://api.anthropic.com/v1",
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

    fn api_key(self) -> String {
        let key_var = match self {
            Self::OpenAi => "OPENAI_API_KEY",
            Self::Anthropic => "ANTHROPIC_API_KEY",
        };
        std::env::var(key_var).unwrap_or_default()
    }

    fn configured_base(self) -> Result<String, FactoryError> {
        let base = match std::env::var(self.base_var()) {
            Ok(base) => self.normalize_override(base),
            Err(std::env::VarError::NotPresent) => return Ok(self.default_base().to_owned()),
            Err(std::env::VarError::NotUnicode(_)) => None,
        };
        base.ok_or_else(|| FactoryError::new(format!("Invalid or unsafe {}", self.base_var())))
    }

    fn normalize_override(self, mut base: String) -> Option<String> {
        if !is_safe_root(&base) {
            return None;
        }
        if base.ends_with('/') {
            base.pop();
        }
        if matches!(self, Self::Anthropic) && base == "https://api.anthropic.com" {
            base.push_str("/v1");
        }
        Some(base)
    }
}

fn is_safe_root(base: &str) -> bool {
    reqwest::Url::parse(base).is_ok_and(|url| {
        url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && (url.scheme() == "https"
                || (url.scheme() == "http"
                    && matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"))))
    })
}

/// Check overrides used by the full models.dev registry, including secondary
/// models a tool can invoke. Report the configuration name, never its value.
pub(super) fn unsafe_gateway_override() -> Option<&'static FactoryError> {
    static ERROR: LazyLock<Option<FactoryError>> = LazyLock::new(|| {
        std::env::vars_os().find_map(|(name, value)| {
            let name = name.to_str()?;
            let id = name.strip_suffix("_BASE_URL")?;
            let provider = id.to_ascii_lowercase().replace('_', "-");
            models_dev_provider(&provider)?;
            (!value.is_empty() && !value.to_str().is_some_and(is_safe_root))
                .then(|| FactoryError::new(format!("Invalid or unsafe {name}")))
        })
    });
    ERROR.as_ref()
}

/// POSTs a Responses body built by the structured-output path, with OpenAI's auth headers.
pub(in super::super) async fn post_responses(
    provider_body: Value,
) -> Option<Result<RawReply, FactoryError>> {
    let mut wire = openai_responses_wire(provider_body);
    Some(match provider_http(WireKind::OpenAi, &mut wire)? {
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
                format!("Bearer {}", WireKind::OpenAi.api_key()),
            ),
            ("content-type".to_owned(), "application/json".to_owned()),
        ]),
        body: provider_body,
    }
}

/// Makes the wire path relative to the SDK's API root and prepares the Rig HTTP client.
/// Missing credentials are distinct from unsafe deployment settings.
pub(super) fn provider_http(
    provider: WireKind,
    wire: &mut WireRequest,
) -> Option<Result<RigHttp, FactoryError>> {
    let base = match provider.configured_base() {
        Ok(base) => base,
        Err(error) => return Some(Err(error)),
    };
    let has_key = match provider {
        WireKind::OpenAi => wire
            .headers
            .get("authorization")
            .and_then(|value| value.strip_prefix("Bearer "))
            .is_some_and(|key| !key.is_empty()),
        WireKind::Anthropic => wire
            .headers
            .get("x-api-key")
            .is_some_and(|key| !key.is_empty()),
    };
    if !has_key {
        return None;
    }
    wire.headers
        .insert("user-agent".to_owned(), provider.user_agent());
    // Rig paths carry `/v1`, which is already part of the default SDK roots.
    if wire.path.starts_with("/v1/") {
        wire.path.drain(..3);
    }
    Some(RigHttp::new(base))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_anthropic_public_origin_and_keeps_custom_https_prefixes() {
        let base = "https://api.anthropic.com/";
        assert_eq!(
            WireKind::Anthropic
                .normalize_override(base.to_owned())
                .as_deref(),
            Some("https://api.anthropic.com/v1")
        );
        assert_eq!(
            WireKind::OpenAi
                .normalize_override("https://gateway.example/openai/".to_owned())
                .as_deref(),
            Some("https://gateway.example/openai")
        );
        assert_eq!(
            WireKind::OpenAi
                .normalize_override("https://api.openai.com/".to_owned())
                .as_deref(),
            Some("https://api.openai.com")
        );
    }

    #[test]
    fn rejects_unsafe_overrides_and_allows_local_http_labs() {
        for base in [
            "http://gateway.example/v1",
            "https://user:password@gateway.example/v1",
            "https://gateway.example/v1?query",
            "https://gateway.example/v1#fragment",
            "",
        ] {
            assert_eq!(WireKind::OpenAi.normalize_override(base.to_owned()), None);
        }
        for base in ["http://localhost:4131/v1", "http://[::1]:4131/v1"] {
            assert_eq!(
                WireKind::OpenAi
                    .normalize_override(base.to_owned())
                    .as_deref(),
                Some(base)
            );
        }
    }
}
