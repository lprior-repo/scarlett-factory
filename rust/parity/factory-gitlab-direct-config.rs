//! Direct GitLab API base-URL parsing, mirroring the pinned SDK's `GitLabApiClient` rules.

use reqwest::Url;
use url::Host;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct GitLabDirectConfig {
    /// The SDK's base URL after its trailing-slash strip. Every request target is
    /// `${api_prefix}${apiPath}${suffix}`, so the prefix may carry a `?`/`#` the SDK never parses.
    pub(super) api_prefix: String,
    pub(super) endpoint_host: String,
}

/// Parse `GITLAB_BASE_URL` exactly as the SDK accepts it: HTTPS anywhere, or HTTP only for a
/// loopback host, with no credentials, query, or fragment. Invalid values return `None`; the
/// caller reports them as configuration errors.
///
/// The SDK tests `username`, `password`, `search` and `hash` for truthiness, so an empty
/// password (`user:@host`), an empty query (`?`) or an empty fragment (`#`) is accepted.
pub(super) fn parse_gitlab_direct_config(raw_base_url: &str) -> Option<GitLabDirectConfig> {
    let base_url = Url::parse(raw_base_url).ok()?;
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
        || base_url.password().is_some_and(|password| !password.is_empty())
        || base_url.query().is_some_and(|query| !query.is_empty())
        || base_url.fragment().is_some_and(|fragment| !fragment.is_empty())
    {
        return None;
    }

    let endpoint_host = match base_url.port() {
        Some(port) => format!("{}:{port}", base_url.host_str()?),
        None => base_url.host_str()?.to_owned(),
    };

    // The SDK strips trailing slashes from the raw string, then fetch parses the concatenation.
    let api_prefix = raw_base_url.trim_end_matches('/').to_owned();
    Url::parse(&format!("{api_prefix}/api/v4/user")).ok()?;
    Some(GitLabDirectConfig {
        api_prefix,
        endpoint_host,
    })
}

/// Parses `${api_prefix}${api_target}` the way the SDK's fetch does.
pub(super) fn request_url(api_prefix: &str, api_target: &str) -> Option<Url> {
    Url::parse(&format!("{api_prefix}{api_target}")).ok()
}

#[cfg(test)]
mod tests {
    use super::{parse_gitlab_direct_config, request_url};

    fn target(raw: &str, api_target: &str) -> Option<String> {
        let config = parse_gitlab_direct_config(raw)?;
        request_url(&config.api_prefix, api_target).map(|url| url.as_str().to_owned())
    }

    #[test]
    fn preserves_base_prefix_and_removes_sdk_trailing_slashes() {
        assert_eq!(
            target("http://127.0.0.1:4123/gitlab/group/repo///", "/api/v4/user").as_deref(),
            Some("http://127.0.0.1:4123/gitlab/group/repo/api/v4/user")
        );
        let config = parse_gitlab_direct_config("http://127.0.0.1:4123/gitlab/group/repo///");
        assert!(matches!(&config, Some(value) if value.endpoint_host == "127.0.0.1:4123"));
    }

    #[test]
    fn accepts_https_hosts_and_loopback_http_like_the_sdk() {
        assert_eq!(
            target("https://gitlab.example.com:8443/base/", "/api/v4/projects").as_deref(),
            Some("https://gitlab.example.com:8443/base/api/v4/projects")
        );
        let production = parse_gitlab_direct_config("https://gitlab.example.com:8443/base/");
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
    fn accepts_empty_truthy_fields_the_sdk_ignores() {
        [
            "http://@127.0.0.1:4123",
            "http://:@127.0.0.1:4123",
            "https://:@gitlab.example.com",
            "https://gitlab.example.com?",
            "https://gitlab.example.com#",
        ]
        .into_iter()
        .for_each(|candidate| {
            assert!(parse_gitlab_direct_config(candidate).is_some(), "{candidate}");
        });
    }

    #[test]
    fn empty_query_and_fragment_shift_the_request_target_like_the_sdk() {
        // The SDK concatenates `${base}/api/v4/projects?…`; WHATWG parsing then moves the
        // path into the query (`?`) or the fragment (`#`), which fetch never sends.
        assert_eq!(
            target("http://127.0.0.1:4123/base?", "/api/v4/projects?membership=true").as_deref(),
            Some("http://127.0.0.1:4123/base?/api/v4/projects?membership=true")
        );
        assert_eq!(
            target("http://127.0.0.1:4123/base#", "/api/v4/projects?membership=true").as_deref(),
            Some("http://127.0.0.1:4123/base#/api/v4/projects?membership=true")
        );
    }

    #[test]
    fn rejects_urls_outside_the_sdk_boundary() {
        [
            "",
            "ftp://gitlab.example.com",
            "http://gitlab.example.com",
            "http://user@127.0.0.1:4123",
            "http://user:pass@127.0.0.1:4123",
            "https://user:pass@gitlab.example.com",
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
    fn builds_request_urls_from_the_raw_string_like_the_sdk() {
        assert_eq!(
            target("http://127.0.0.1:80/%C3%A9///", "/api/v4/user").as_deref(),
            Some("http://127.0.0.1/%C3%A9/api/v4/user")
        );
        // A trailing space defeats the SDK's `/+$` strip, so the slashes stay and the space
        // is percent-encoded by the URL parser.
        assert_eq!(
            target("http://127.0.0.1:80/%C3%A9/// ", "/api/v4/user").as_deref(),
            Some("http://127.0.0.1/%C3%A9///%20/api/v4/user")
        );
    }
}
