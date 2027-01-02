use std::{collections::BTreeMap, sync::LazyLock};

use rig_reqwest::reqwest::{self, header::HeaderMap};
use serde_json::Value;

use crate::turn::FactoryError;
use crate::turn::models_dev;
use crate::turn::provider::WireRequest;
use crate::turn::rig_boundary::ChatProvider;
use crate::turn::rig_http::{RawReply, RigHttp};
use crate::turn::turn_wire::WireKind;

pub(crate) const SCARLETT_USER_AGENT: &str = concat!("Scarlett/", env!("CARGO_PKG_VERSION"));

pub(crate) fn structured_user_agent(_provider: &str) -> String {
    SCARLETT_USER_AGENT.to_owned()
}

pub trait WireEndpoint {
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
        SCARLETT_USER_AGENT.to_owned()
    }

    fn api_key(self) -> String {
        let key_var = match self {
            Self::OpenAi => "OPENAI_API_KEY",
            Self::Anthropic => "ANTHROPIC_API_KEY",
        };
        match std::env::var(key_var) {
            Ok(key) => key,
            Err(_) => String::new(),
        }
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
        if !is_safe_provider_base(&base) {
            return None;
        }
        base.truncate(base.trim_end_matches('/').len());
        if matches!(self, Self::Anthropic) && base == "https://api.anthropic.com" {
            base.push_str("/v1");
        }
        Some(base)
    }
}

pub(crate) fn is_safe_provider_base(base: &str) -> bool {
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

pub fn unsafe_gateway_override() -> Option<&'static FactoryError> {
    static ERROR: LazyLock<Option<FactoryError>> = LazyLock::new(|| {
        std::env::vars_os().find_map(|(name, value)| {
            let name = name.to_str()?;
            let id = name.strip_suffix("_BASE_URL")?;
            let provider = id.to_ascii_lowercase().replace('_', "-");
            models_dev::provider(&provider)?;
            (!value.is_empty() && !value.to_str().is_some_and(is_safe_provider_base))
                .then(|| FactoryError::new(format!("Invalid or unsafe {name}")))
        })
    });
    ERROR.as_ref()
}

pub async fn post_responses(provider_body: Value) -> Option<Result<RawReply, FactoryError>> {
    let mut wire = openai_responses_wire(provider_body);
    Some(match provider_http(WireKind::OpenAi, &mut wire)? {
        Ok(http) => http.send_raw(&wire).await,
        Err(error) => Err(error),
    })
}

pub fn openai_responses_wire(provider_body: Value) -> WireRequest {
    responses_with_key(provider_body, &WireKind::OpenAi.api_key())
}

pub(crate) fn responses_with_key(provider_body: Value, key: &str) -> WireRequest {
    WireRequest {
        path: "/v1/responses".to_owned(),
        headers: BTreeMap::from([
            ("authorization".to_owned(), format!("Bearer {key}")),
            ("content-type".to_owned(), "application/json".to_owned()),
        ]),
        body: provider_body,
    }
}

pub fn provider_http(
    provider: WireKind,
    wire: &mut WireRequest,
) -> Option<Result<RigHttp, FactoryError>> {
    provider_http_with_scope(provider, wire, None)
}

pub fn provider_http_scoped(
    provider: WireKind,
    wire: &mut WireRequest,
    tenant: &str,
    policy: &str,
) -> Option<Result<RigHttp, FactoryError>> {
    provider_http_with_scope(provider, wire, Some((tenant, policy)))
}

fn provider_http_with_scope(
    provider: WireKind,
    wire: &mut WireRequest,
    scope: Option<(&str, &str)>,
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
    has_key.then(|| configure_http(wire, base, scope))
}

pub fn loopback_http(base: &str, wire: &mut WireRequest) -> Result<RigHttp, FactoryError> {
    let parsed = match reqwest::Url::parse(base) {
        Ok(url) => url,
        Err(_) => return Err(FactoryError::new("Invalid loopback provider base")),
    };
    if parsed.scheme() != "http"
        || !matches!(parsed.host_str(), Some("127.0.0.1" | "[::1]"))
        || !is_safe_provider_base(base)
    {
        return Err(FactoryError::new("Invalid loopback provider base"));
    }
    configure_http(wire, parsed.as_str().trim_end_matches('/').to_owned(), None)
}

pub fn chat_http_scoped(
    provider: ChatProvider,
    wire: &mut WireRequest,
    tenant: &str,
    policy: &str,
) -> Result<RigHttp, FactoryError> {
    chat_http_with_scope(provider, wire, Some((tenant, policy)))
}

fn chat_http_with_scope(
    provider: ChatProvider,
    wire: &mut WireRequest,
    scope: Option<(&str, &str)>,
) -> Result<RigHttp, FactoryError> {
    let name = provider.name();
    let base = models_dev::base_url(name)
        .or_else(|| match provider {
            ChatProvider::Cerebras => Some("https://api.cerebras.ai/v1".into()),
            ChatProvider::DeepInfra => Some("https://api.deepinfra.com/v1".into()),
            ChatProvider::Together => Some("https://api.together.xyz/v1".into()),
            _ => None,
        })
        .filter(|url| is_safe_provider_base(url))
        .ok_or_else(|| {
            FactoryError::new(format!(
                "Invalid or unsafe {}_BASE_URL",
                name.to_ascii_uppercase()
            ))
        })?;
    configure_http(wire, base.trim_end_matches('/').to_owned(), scope)
}

fn configure_http(
    wire: &mut WireRequest,
    base: String,
    scope: Option<(&str, &str)>,
) -> Result<RigHttp, FactoryError> {
    configure_wire(wire);
    let Some((tenant, policy)) = scope else {
        return RigHttp::new(base);
    };
    RigHttp::with_pool_scope(base, tenant, &credential_scope(wire)?, policy)
}

/// Client for an endpoint a user saved. `headers` carry its secrets under names
/// only that user knows, so a redirect is returned instead of followed.
pub fn custom_http_scoped(
    base: &str,
    headers: &HeaderMap,
    wire: &mut WireRequest,
    tenant: &str,
    policy: &str,
) -> Result<RigHttp, FactoryError> {
    configure_wire(wire);
    wire.headers.remove("authorization");
    for (name, value) in headers {
        let value = value
            .to_str()
            .map_err(|_| FactoryError::new(format!("Provider header {name} is not valid text")))?;
        wire.headers
            .insert(name.as_str().to_owned(), value.to_owned());
    }
    RigHttp::with_pool_scope_no_redirects(
        base.trim_end_matches('/'),
        tenant,
        &credential_scope(wire)?,
        policy,
    )
}

fn credential_scope(wire: &WireRequest) -> Result<String, FactoryError> {
    let mut credential_hasher = blake3::Hasher::new();
    for (name, value) in &wire.headers {
        let name_len = u64::try_from(name.len())
            .map_err(|_| FactoryError::new("Provider header name is too long"))?;
        let value_len = u64::try_from(value.len())
            .map_err(|_| FactoryError::new("Provider header value is too long"))?;
        credential_hasher.update(&name_len.to_be_bytes());
        credential_hasher.update(name.as_bytes());
        credential_hasher.update(&value_len.to_be_bytes());
        credential_hasher.update(value.as_bytes());
    }
    Ok(credential_hasher.finalize().to_hex().to_string())
}

fn configure_wire(wire: &mut WireRequest) {
    wire.headers
        .insert("user-agent".to_owned(), SCARLETT_USER_AGENT.to_owned());
    if wire.path.starts_with("/v1/") {
        wire.path.drain(..3);
    }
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
    fn trims_every_trailing_slash_before_joining_provider_path() {
        // RigHttp joins base + path directly, so a repeated trailing slash in an
        // explicit endpoint override would double the separator in the request URL.
        assert_eq!(
            WireKind::OpenAi
                .normalize_override("http://127.0.0.1:4131/v1//".to_owned())
                .as_deref(),
            Some("http://127.0.0.1:4131/v1")
        );
        assert_eq!(
            WireKind::Anthropic
                .normalize_override("https://api.anthropic.com//".to_owned())
                .as_deref(),
            Some("https://api.anthropic.com/v1")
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

    #[test]
    fn loopback_uses_native_identity_without_dropping_provider_headers() {
        let mut wire = WireRequest {
            path: "/v1/messages".to_owned(),
            headers: BTreeMap::from([
                ("x-api-key".to_owned(), "anthropic-secret".to_owned()),
                ("content-type".to_owned(), "application/json".to_owned()),
                ("anthropic-version".to_owned(), "2023-06-01".to_owned()),
            ]),
            body: Value::Null,
        };

        let _http = loopback_http("http://127.0.0.1:4131/v1", &mut wire).unwrap();

        assert_eq!(wire.path, "/messages");
        assert_eq!(
            wire.headers.get("user-agent").map(String::as_str),
            Some(SCARLETT_USER_AGENT)
        );
        assert_eq!(
            wire.headers.get("x-api-key").map(String::as_str),
            Some("anthropic-secret")
        );
        assert_eq!(
            wire.headers.get("content-type").map(String::as_str),
            Some("application/json")
        );
        assert_eq!(
            wire.headers.get("anthropic-version").map(String::as_str),
            Some("2023-06-01")
        );
        assert_eq!(WireKind::OpenAi.user_agent(), SCARLETT_USER_AGENT);
        assert_eq!(WireKind::Anthropic.user_agent(), SCARLETT_USER_AGENT);
        assert_eq!(structured_user_agent("google"), SCARLETT_USER_AGENT);
    }
}
