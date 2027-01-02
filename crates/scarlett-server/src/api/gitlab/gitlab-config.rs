use url::Url;

use super::factory_js_text;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct GitLabConfig {
    pub(super) base_url: Url,
    pub(super) user_url: Url,
    pub(super) projects_url: Url,
    pub(super) endpoint_host: String,
}

fn api_url(base_url: &Url, resource: &str) -> Option<Url> {
    let mut url = base_url.clone();
    url.set_query(None);
    url.set_fragment(None);
    url.path_segments_mut()
        .ok()?
        .pop_if_empty()
        .extend(["api", "v4", resource]);
    Some(url)
}

pub(in crate::units) fn validated_base_url(raw_base_url: &str) -> Option<Url> {
    let base_url = raw_base_url
        .trim_matches(factory_js_text::is_whitespace)
        .trim_end_matches('/');
    let (_, rest) = base_url.split_once("://")?;
    let authority = rest.split(['/', '\\', '?', '#']).next()?;
    if authority.contains('@') {
        return None;
    }

    let base_url = Url::parse(base_url).ok()?;
    let hostname = base_url
        .host_str()?
        .trim_start_matches('[')
        .trim_end_matches(']');
    let loopback = hostname == "localhost"
        || hostname == "::1"
        || hostname
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|address| address.is_loopback());
    let scheme_allowed = match base_url.scheme() {
        "https" => true,
        "http" => loopback,
        _ => false,
    };
    if !scheme_allowed
        || !base_url.username().is_empty()
        || base_url.password().is_some()
        || base_url.query().is_some_and(|query| !query.is_empty())
        || base_url
            .fragment()
            .is_some_and(|fragment| !fragment.is_empty())
    {
        return None;
    }

    Some(base_url)
}

pub(super) fn parse_gitlab_config(raw_base_url: &str) -> Option<GitLabConfig> {
    let base_url = validated_base_url(raw_base_url)?;
    let endpoint_host = match base_url.port() {
        Some(port) => format!("{}:{port}", base_url.host_str()?),
        None => base_url.host_str()?.to_owned(),
    };

    let user_url = api_url(&base_url, "user")?;
    let projects_url = api_url(&base_url, "projects")?;
    Some(GitLabConfig {
        base_url,
        user_url,
        projects_url,
        endpoint_host,
    })
}

#[cfg(test)]
mod tests {
    use super::parse_gitlab_config;

    #[test]
    fn preserves_base_path_and_removes_trailing_slashes() {
        let config = parse_gitlab_config("http://127.0.0.1:4123/gitlab/group/repo///");
        assert!(
            matches!(&config, Some(value) if value.user_url.as_str() == "http://127.0.0.1:4123/gitlab/group/repo/api/v4/user")
        );
        assert!(matches!(&config, Some(value) if value.endpoint_host == "127.0.0.1:4123"));
    }

    #[test]
    fn accepts_https_hosts_and_loopback_http() {
        let config = parse_gitlab_config("https://gitlab.com");
        assert!(matches!(&config, Some(value) if value.endpoint_host == "gitlab.com"));
        assert!(
            matches!(&config, Some(value) if value.projects_url.as_str() == "https://gitlab.com/api/v4/projects")
        );
        assert!(parse_gitlab_config("http://localhost:4123").is_some());
        assert!(parse_gitlab_config("http://[::1]:4123").is_some());
        assert!(parse_gitlab_config("http://127.0.0.2:4123").is_some());
    }

    #[test]
    fn rejects_urls_the_original_client_rejects() {
        [
            "",
            "ftp://gitlab.com",
            "http://gitlab.example.com",
            "http://user@127.0.0.1:4123",
            "http://@127.0.0.1:4123",
            "https://user:pass@gitlab.com",
            "https://gitlab.com?query=1",
            "https://gitlab.com#fragment",
            "not a URL",
        ]
        .into_iter()
        .for_each(|candidate| {
            assert!(parse_gitlab_config(candidate).is_none(), "{candidate}");
        });
    }

    #[test]
    fn accepts_empty_query_and_fragment_markers_like_url_search_and_hash() {
        let query = parse_gitlab_config("https://gitlab.com?");
        assert!(
            matches!(&query, Some(value) if value.user_url.as_str() == "https://gitlab.com/api/v4/user")
        );
        assert!(
            matches!(&query, Some(value) if value.projects_url.as_str() == "https://gitlab.com/api/v4/projects")
        );

        let fragment = parse_gitlab_config("https://gitlab.com#");
        assert!(
            matches!(&fragment, Some(value) if value.user_url.as_str() == "https://gitlab.com/api/v4/user")
        );
        assert!(
            matches!(&fragment, Some(value) if value.projects_url.as_str() == "https://gitlab.com/api/v4/projects")
        );
    }

    #[test]
    fn uses_normalized_url_host_and_preserves_encoded_path_segments() {
        let config = parse_gitlab_config(" http://127.0.0.1:80/%C3%A9/// ");
        assert!(matches!(&config, Some(value) if value.user_url.path() == "/%C3%A9/api/v4/user"));
        assert!(
            matches!(&config, Some(value) if value.user_url.as_str() == "http://127.0.0.1/%C3%A9/api/v4/user")
        );
        assert!(matches!(&config, Some(value) if value.endpoint_host == "127.0.0.1"));
        assert!(
            matches!(&config, Some(value) if value.projects_url.path() == "/%C3%A9/api/v4/projects")
        );
    }
}
