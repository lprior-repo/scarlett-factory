use crate::auth::local_auth::hostname_of;

pub const PLATFORM_AUTH_PROVIDER: &str = "mastra-studio";
pub const CUSTOM_DOMAIN_UNSUPPORTED_ERROR: &str = "custom_domain_unsupported";
pub const PLATFORM_AUTH_DOMAINS: [&str; 2] = ["mastra.cloud", "mastra.ai"];
pub const LOOPBACK_HOSTS: [&str; 3] = ["localhost", "127.0.0.1", "[::1]"];

pub fn is_platform_auth_supported_host(hostname: &str) -> bool {
    let normalized = hostname.to_lowercase();
    if LOOPBACK_HOSTS.contains(&normalized.as_str()) || normalized.ends_with(".localhost") {
        return true;
    }
    PLATFORM_AUTH_DOMAINS
        .iter()
        .any(|domain| normalized == *domain || normalized.ends_with(&format!(".{domain}")))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidPublicUrl;

pub fn is_platform_auth_custom_domain(
    provider_name: &str,
    public_url: Option<&str>,
) -> Result<bool, InvalidPublicUrl> {
    if provider_name != PLATFORM_AUTH_PROVIDER {
        return Ok(false);
    }
    let Some(public_url) = public_url.filter(|value| !value.is_empty()) else {
        return Ok(false);
    };
    let Some(host) = hostname_of(public_url) else {
        return Err(InvalidPublicUrl);
    };
    Ok(!is_platform_auth_supported_host(&host))
}
