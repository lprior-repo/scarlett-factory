use crate::auth::local_auth::{hostname_of, is_loopback_hostname};

pub const PLATFORM_AUTH_PROVIDER: &str = "scarlett-studio";
pub const CUSTOM_DOMAIN_UNSUPPORTED_ERROR: &str = "custom_domain_unsupported";

pub fn is_platform_auth_supported_host(hostname: &str) -> bool {
    is_loopback_hostname(hostname)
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
