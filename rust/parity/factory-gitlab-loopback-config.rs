//! Opt-in configuration parsing for disposable loopback GitLab comparisons.

use reqwest::Url;

use super::factory_js_text;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct GitLabLoopbackConfig {
    pub(super) user_url: Url,
    pub(super) projects_url: Url,
    pub(super) endpoint_host: String,
}

/// Parse a process-provided base URL into an explicitly loopback-only config.
/// Invalid or unsupported values stay on the existing (non-native) path.
pub(super) fn parse_gitlab_loopback_config(raw_base_url: &str) -> Option<GitLabLoopbackConfig> {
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
    if base_url.scheme() != "http"
        || base_url.host_str() != Some("127.0.0.1")
        || !base_url.username().is_empty()
        || base_url.password().is_some()
        || base_url.query().is_some()
        || base_url.fragment().is_some()
    {
        return None;
    }

    let endpoint_host = match base_url.port() {
        Some(port) => format!("127.0.0.1:{port}"),
        None => "127.0.0.1".to_owned(),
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
    Some(GitLabLoopbackConfig {
        user_url,
        projects_url,
        endpoint_host,
    })
}

#[cfg(test)]
mod tests {
    use super::parse_gitlab_loopback_config;

    #[test]
    fn preserves_loopback_prefix_and_removes_sdk_trailing_slashes() {
        let config = parse_gitlab_loopback_config("http://127.0.0.1:4123/gitlab/group/repo///");
        assert!(
            matches!(&config, Some(value) if value.user_url.as_str() == "http://127.0.0.1:4123/gitlab/group/repo/api/v4/user")
        );
        assert!(matches!(&config, Some(value) if value.endpoint_host == "127.0.0.1:4123"));
    }

    #[test]
    fn rejects_urls_outside_the_disposable_http_loopback_boundary() {
        [
            "",
            "https://127.0.0.1",
            "http://localhost:4123",
            "http://127.0.0.2:4123",
            "http://user@127.0.0.1:4123",
            "http://@127.0.0.1:4123",
            "http://127.0.0.1:4123?query=1",
            "http://127.0.0.1:4123#fragment",
            "not a URL",
        ]
        .into_iter()
        .for_each(|candidate| {
            assert!(parse_gitlab_loopback_config(candidate).is_none());
        });
    }

    #[test]
    fn uses_normalized_url_host_and_preserves_encoded_path_segments() {
        let config = parse_gitlab_loopback_config(" http://127.0.0.1:80/%C3%A9/// ");
        assert!(matches!(&config, Some(value) if value.user_url.path() == "/%C3%A9/api/v4/user"));
        assert!(matches!(&config, Some(value) if value.endpoint_host == "127.0.0.1"));
        assert!(
            matches!(&config, Some(value) if value.projects_url.path() == "/%C3%A9/api/v4/projects")
        );
    }
}
