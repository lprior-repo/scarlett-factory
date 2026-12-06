//! Native port of GitLab's `parseIssueLocator` and `parsePositiveInteger`.
//!
//! The parser prefers the shorthand `group/project#iid`, even when that text
//! could also be interpreted as a URL.

use url::Url;

use crate::gitlab_url;

/// A project-qualified issue parsed without looking up a GitLab installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueLocator {
    /// `None` for shorthand; a URL with no host retains `Some("")`.
    pub host: Option<String>,
    pub project_path: String,
    pub issue_iid: u64,
}

fn parse_positive_integer(value: &str) -> Option<u64> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let parsed = value.parse::<u64>().ok()?;
    (parsed > 0 && parsed <= 9_007_199_254_740_991).then_some(parsed)
}

/// Parses a GitLab issue locator using the pinned Factory's shorthand-first
/// behavior. Shorthand locators have no host; URL locators preserve `URL.host`.
pub fn parse_issue_locator(value: &str) -> Option<IssueLocator> {
    if let Some((project, iid)) = value.rsplit_once('#')
        && !iid.is_empty()
        && iid.bytes().all(|byte| byte.is_ascii_digit())
        && !contains_ecma_line_terminator(project)
    {
        let issue_iid = parse_positive_integer(iid)?;
        let project_path = project.trim_matches('/');
        return (!project_path.is_empty()).then(|| IssueLocator {
            host: None,
            project_path: project_path.to_owned(),
            issue_iid,
        });
    }

    let url = Url::parse(value).ok()?;
    let path = url.path().strip_prefix('/')?;
    let marker = "/-/issues/";
    let marker_index = path.rfind(marker)?;
    let project_encoded = &path[..marker_index];
    let iid_part = &path[marker_index + marker.len()..];
    let iid = iid_part.strip_suffix('/').map_or(iid_part, |value| value);
    if project_encoded.is_empty() || iid.contains('/') {
        return None;
    }
    let issue_iid = parse_positive_integer(iid)?;
    let project_path = gitlab_url::decode_uri_component(project_encoded)?;
    let host = gitlab_url::host(&url).to_owned();
    Some(IssueLocator {
        host: Some(host),
        project_path,
        issue_iid,
    })
}

fn contains_ecma_line_terminator(value: &str) -> bool {
    value
        .chars()
        .any(|character| matches!(character, '\n' | '\r' | '\u{2028}' | '\u{2029}'))
}

#[cfg(test)]
mod tests {
    use super::{IssueLocator, parse_issue_locator, parse_positive_integer};

    #[test]
    fn parses_shorthand_and_preserves_nested_project_path() {
        assert_eq!(
            parse_issue_locator("///group/subgroup/project///#42"),
            Some(IssueLocator {
                host: None,
                project_path: "group/subgroup/project".into(),
                issue_iid: 42,
            })
        );
        assert_eq!(
            parse_issue_locator("group#name/project#42").map(|locator| locator.project_path),
            Some("group#name/project".into())
        );
        assert_eq!(
            parse_issue_locator("not a url#7"),
            Some(IssueLocator {
                host: None,
                project_path: "not a url".into(),
                issue_iid: 7,
            })
        );
    }

    #[test]
    fn shorthand_dot_does_not_match_ecmascript_line_terminators() {
        for separator in ['\n', '\r', '\u{2028}', '\u{2029}'] {
            let value = format!("group/{separator}repo#7");
            assert_eq!(parse_issue_locator(&value), None, "{separator:?}");
        }
    }

    #[test]
    fn parses_url_paths_and_decodes_component_without_form_semantics() {
        assert_eq!(
            parse_issue_locator(
                "https://gitlab.example:8443/group/sub%20group/project%2Fchild/-/issues/9/"
            ),
            Some(IssueLocator {
                host: Some("gitlab.example:8443".into()),
                project_path: "group/sub group/project/child".into(),
                issue_iid: 9,
            })
        );
        assert_eq!(
            parse_issue_locator("https://gitlab.example/group/a+b/-/issues/1")
                .map(|locator| locator.project_path),
            Some("group/a+b".into())
        );
    }

    #[test]
    fn url_host_preserves_ipv6_and_normalizes_default_ports() {
        assert_eq!(
            parse_issue_locator("https://[::1]:8443/group/repo/-/issues/7")
                .map(|locator| locator.host),
            Some(Some("[::1]:8443".into()))
        );
        assert_eq!(
            parse_issue_locator("https://[::1]:443/group/repo/-/issues/7")
                .map(|locator| locator.host),
            Some(Some("[::1]".into()))
        );
        assert_eq!(
            parse_issue_locator("https://gitlab.example:443/group/repo/-/issues/7")
                .map(|locator| locator.host),
            Some(Some("gitlab.example".into()))
        );
    }

    #[test]
    fn file_urls_retain_the_empty_url_host() {
        assert_eq!(
            parse_issue_locator("file:///group/repo/-/issues/7"),
            Some(IssueLocator {
                host: Some(String::new()),
                project_path: "group/repo".into(),
                issue_iid: 7,
            })
        );
    }

    #[test]
    fn accepts_only_positive_javascript_safe_integers() {
        assert_eq!(
            parse_positive_integer("9007199254740991"),
            Some(9_007_199_254_740_991)
        );
        assert_eq!(parse_positive_integer("9007199254740992"), None);
        assert_eq!(parse_positive_integer("0"), None);
        assert_eq!(parse_positive_integer("01"), Some(1));
        assert_eq!(parse_positive_integer("١"), None);
    }

    #[test]
    fn rejects_invalid_percent_escapes_and_utf8() {
        for project in ["group%", "group%2", "group%GG", "group%C3%28"] {
            let value = format!("https://gitlab.example/{project}/-/issues/3");
            assert_eq!(parse_issue_locator(&value), None, "{project}");
        }
    }
}
