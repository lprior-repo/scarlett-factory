//! Direct GitLab API base-URL parsing, mirroring the pinned SDK's `GitLabApiClient` rules.

use reqwest::Url;
use url::Host;

use super::factory_js_text;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct GitLabDirectConfig {
    pub(super) user_url: Url,
    pub(super) projects_url: Url,
    pub(super) endpoint_host: String,
}

/// Parse `GITLAB_BASE_URL` exactly as the SDK accepts it: HTTPS anywhere, or HTTP only for a
/// loopback host, with no credentials, query, or fragment. `endpoint_host` is `new URL(base).host`.
/// Invalid values return `None`; the caller reports them as configuration errors.
pub(super) fn parse_gitlab_direct_config(raw_base_url: &str) -> Option<GitLabDirectConfig> {
    let base_url = raw_base_url
        .trim_matches(factory_js_text::is_whitespace)
        .trim_end_matches('/');
    // URL canonicalization can erase empty userinfo; check the input authority first.
    let (_, rest) = base_url.split_once("://")?;
    let authority = rest.split(['/', '\\', '?', '#']).next()?;
    if authority.contains('@') {
        return None;
    }

    let base_url = Url::parse(base_url).ok()?;
    let loopback = match base_url.host()? {
        Host::Domain(domain) => domain.eq_ignore_ascii_case("localhost"),
        Host::Ipv4(address) => address.is_loopback(),
        Host::Ipv6(address) => address.is_loopback(),
    };
    let scheme_allowed = match base_url.scheme() {
        "https" => true,
        "http" => loopback,
        _ => false,
    };
    if !scheme_allowed
        || !base_url.username().is_empty()
        || base_url.password().is_some()
        || base_url.query().is_some()
        || base_url.fragment().is_some()
    {
        return None;
    }

    let endpoint_host = match base_url.port() {
        Some(port) => format!("{}:{port}", base_url.host_str()?),
        None => base_url.host_str()?.to_owned(),
    };

    let user_url = Url::parse(&format!(
        "{}/api/v4/user",
        base_url.as_str().trim_end_matches('/')
    ))
    .ok()?;
    let projects_url = Url::parse(&format!(
        "{}/api/v4/projects",
        base_url.as_str().trim_end_matches('/')
    ))
    .ok()?;
    Some(GitLabDirectConfig {
        user_url,
        projects_url,
        endpoint_host,
    })
}

#[cfg(test)]
mod tests {
    use super::parse_gitlab_direct_config;

    #[test]
    fn preserves_base_prefix_and_removes_sdk_trailing_slashes() {
        let config = parse_gitlab_direct_config("http://127.0.0.1:4123/gitlab/group/repo///");
        assert!(
            matches!(&config, Some(value) if value.user_url.as_str() == "http://127.0.0.1:4123/gitlab/group/repo/api/v4/user")
        );
        assert!(matches!(&config, Some(value) if value.endpoint_host == "127.0.0.1:4123"));
    }

    #[test]
    fn accepts_https_hosts_and_loopback_http_like_the_sdk() {
        let production = parse_gitlab_direct_config("https://gitlab.example.com:8443/base/");
        assert!(
            matches!(&production, Some(value) if value.user_url.as_str() == "https://gitlab.example.com:8443/base/api/v4/user")
        );
        assert!(
            matches!(&production, Some(value) if value.projects_url.as_str() == "https://gitlab.example.com:8443/base/api/v4/projects")
        );
        assert!(matches!(&production, Some(value) if value.endpoint_host == "gitlab.example.com:8443"));
        assert!(matches!(
            parse_gitlab_direct_config("https://gitlab.example.com:443"),
            Some(value) if value.endpoint_host == "gitlab.example.com"
        ));
        assert!(matches!(
            parse_gitlab_direct_config("http://LOCALHOST:4123"),
            Some(value) if value.endpoint_host == "localhost:4123"
        ));
        assert!(matches!(
            parse_gitlab_direct_config("http://[::1]:4123"),
            Some(value) if value.endpoint_host == "[::1]:4123"
        ));
        assert!(parse_gitlab_direct_config("http://127.0.0.2:4123").is_some());
    }

    #[test]
    fn rejects_urls_outside_the_sdk_boundary() {
        [
            "",
            "ftp://gitlab.example.com",
            "http://gitlab.example.com",
            "http://user@127.0.0.1:4123",
            "https://user:pass@gitlab.example.com",
            "http://@127.0.0.1:4123",
            "https://gitlab.example.com?query=1",
            "https://gitlab.example.com#fragment",
            "not a URL",
        ]
        .into_iter()
        .for_each(|candidate| {
            assert!(parse_gitlab_direct_config(candidate).is_none(), "{candidate}");
        });
    }

    #[test]
    fn uses_normalized_url_host_and_preserves_encoded_path_segments() {
        let config = parse_gitlab_direct_config(" http://127.0.0.1:80/%C3%A9/// ");
        assert!(matches!(&config, Some(value) if value.user_url.path() == "/%C3%A9/api/v4/user"));
        assert!(matches!(&config, Some(value) if value.endpoint_host == "127.0.0.1"));
        assert!(
            matches!(&config, Some(value) if value.projects_url.path() == "/%C3%A9/api/v4/projects")
        );
    }
}
