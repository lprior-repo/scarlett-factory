//! Pure grammar for GitLab session merge-request arguments.
//!
//! Pinned source: `@mastra/factory/dist/integrations/gitlab/session-subscriptions.js`
//! (7, 14–35; helper call sites 104–105, 129, 138, 148). The input schema on
//! line 14 is a separate Zod boundary and is intentionally not implemented here.

use serde_json::Value;

const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
const INVALID_TARGET_MESSAGE: &str = "Merge request must belong to ";

/// A GitLab merge-request URL accepted by the session helper.
#[derive(Debug, Clone, PartialEq)]
pub struct MergeRequestUrl {
    pub host: String,
    pub project_path: String,
    pub iid: f64,
}

/// Active repository identity used only for the helper's URL ownership check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MergeRequestTarget<'a> {
    pub host: &'a str,
    pub project_path: &'a str,
}

/// The helper's ownership diagnostic, rendered exactly as its JavaScript counterpart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeRequestTargetError {
    pub message: String,
}

impl std::fmt::Display for MergeRequestTargetError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for MergeRequestTargetError {}

/// Parses the URL grammar without applying the Zod tool-argument schema.
///
/// This mirrors the helper's trim, case-insensitive URL shape, positive safe-IID
/// check, normalized host, and trailing-slash-only project-path handling.
pub fn parse_merge_request_url(url: &str) -> Option<MergeRequestUrl> {
    let url = url.trim_matches(crate::js_whitespace);
    let (scheme, remainder) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let (raw_host, path_and_iid) = remainder.split_once('/')?;
    if raw_host.is_empty() || raw_host.chars().any(crate::js_whitespace) {
        return None;
    }
    let (raw_project_path, iid) = split_project_and_iid(path_and_iid)?;
    let iid = iid.parse::<f64>().ok()?;
    if iid <= 0.0 || iid.fract() != 0.0 || iid > MAX_SAFE_INTEGER {
        return None;
    }
    Some(MergeRequestUrl {
        host: crate::gitlab_reference::normalize_gitlab_host(raw_host),
        project_path: raw_project_path.trim_end_matches('/').to_owned(),
        iid,
    })
}

/// Parses the helper's runtime string-or-number value and checks URL ownership.
///
/// Numeric values are returned verbatim, and ASCII digit-only strings are
/// converted using JavaScript `Number` semantics without the URL IID checks.
/// Zod's integer/positive checks apply only to the tool boundary, not here.
pub fn parse_merge_request(
    value: &Value,
    target: MergeRequestTarget<'_>,
) -> Result<f64, MergeRequestTargetError> {
    if let Some(number) = value.as_f64() {
        return Ok(number);
    }
    let Some(value) = value.as_str() else {
        return Err(target_error(target));
    };
    if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Ok(value.parse::<f64>().unwrap_or(f64::INFINITY));
    }
    let Some(parsed) = parse_merge_request_url(value) else {
        return Err(target_error(target));
    };
    if parsed.host != target.host
        || normalize_path(&parsed.project_path) != normalize_path(target.project_path)
    {
        return Err(target_error(target));
    }
    Ok(parsed.iid)
}

fn split_project_and_iid(path: &str) -> Option<(&str, &str)> {
    path.char_indices().find_map(|(index, _)| {
        let marker = "/-/merge_requests/";
        let marker_end = index.checked_add(marker.len())?;
        if !path.get(index..marker_end)?.eq_ignore_ascii_case(marker) {
            return None;
        }
        let project_path = path.get(..index)?;
        let suffix = path.get(marker_end..)?;
        let digits = suffix.strip_suffix('/').map_or(suffix, |digits| digits);
        (!project_path.is_empty()
            && !project_path
                .chars()
                .any(|c| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}'))
            && !digits.is_empty()
            && digits.bytes().all(|byte| byte.is_ascii_digit()))
        .then_some((project_path, digits))
    })
}

fn normalize_path(path: &str) -> String {
    path.trim_matches('/').to_lowercase()
}

fn target_error(target: MergeRequestTarget<'_>) -> MergeRequestTargetError {
    MergeRequestTargetError {
        message: format!(
            "{INVALID_TARGET_MESSAGE}{}/{}.",
            target.host, target.project_path
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::{MergeRequestTarget, parse_merge_request, parse_merge_request_url};
    use serde_json::json;

    #[test]
    fn parses_case_insensitive_urls_and_normalizes_host_and_trailing_project_slashes() {
        assert_eq!(
            parse_merge_request_url(
                "  hTtPs://GITLAB.Example./Group/SubProject///-/MERGE_REQUESTS/17/ \n"
            ),
            Some(super::MergeRequestUrl {
                host: "gitlab.example".to_owned(),
                project_path: "Group/SubProject".to_owned(),
                iid: 17.0,
            })
        );
        assert_eq!(
            parse_merge_request_url("https://gitlab.example///-/merge_requests/1"),
            Some(super::MergeRequestUrl {
                host: "gitlab.example".to_owned(),
                project_path: String::new(),
                iid: 1.0,
            })
        );
        assert_eq!(
            parse_merge_request_url("https://gitlab.example/group/project?foo/-/merge_requests/1")
                .map(|parsed| parsed.project_path),
            Some("group/project?foo".to_owned())
        );
    }

    #[test]
    fn rejects_malformed_and_non_positive_or_unsafe_url_iids() {
        [
            "https://gitlab.example/group/project/-/merge_requests/0",
            "https://gitlab.example/group/project/-/merge_requests/9007199254740992",
            "https://gitlab.example/group/project/-/merge_requests/1?tab=overview",
            "ftp://gitlab.example/group/project/-/merge_requests/1",
            "https://gitlab.example//-/merge_requests/1",
            "https://gitlab.example/group/\u{2028}project/-/merge_requests/1",
        ]
        .into_iter()
        .for_each(|url| assert_eq!(parse_merge_request_url(url), None));
    }

    #[test]
    fn numeric_values_and_digit_strings_follow_helper_not_zod_validation() {
        let target = MergeRequestTarget {
            host: "gitlab.example",
            project_path: "Group/Project",
        };
        assert_eq!(parse_merge_request(&json!(-3.5), target).ok(), Some(-3.5));
        assert_eq!(parse_merge_request(&json!("000"), target).ok(), Some(0.0));
        assert_eq!(parse_merge_request(&json!("042"), target).ok(), Some(42.0));
        assert_eq!(
            parse_merge_request(&json!("9007199254740992"), target).ok(),
            Some(9_007_199_254_740_992.0)
        );
        assert!(parse_merge_request(&json!("+42"), target).is_err());
        assert!(parse_merge_request(&json!(" 42"), target).is_err());
    }

    #[test]
    fn url_requires_case_insensitive_project_and_exact_normalized_host() {
        let target = MergeRequestTarget {
            host: "gitlab.example",
            project_path: "Group/Project",
        };
        assert_eq!(
            parse_merge_request(
                &json!("https://GITLAB.EXAMPLE/group/PROJECT/-/merge_requests/9/"),
                target
            )
            .ok(),
            Some(9.0)
        );
        assert!(
            parse_merge_request(
                &json!("https://other.example/group/project/-/merge_requests/9"),
                target
            )
            .is_err()
        );
        assert!(
            parse_merge_request(
                &json!("https://gitlab.example/group/other/-/merge_requests/9"),
                target
            )
            .is_err()
        );
    }

    #[test]
    fn invalid_and_foreign_urls_share_the_original_diagnostic() {
        let target = MergeRequestTarget {
            host: "gitlab.example",
            project_path: "group/project",
        };
        let expected = "Merge request must belong to gitlab.example/group/project.";
        [
            json!("not a merge request URL"),
            json!("https://other.example/group/project/-/merge_requests/1"),
        ]
        .into_iter()
        .for_each(|value| {
            let error = parse_merge_request(&value, target);
            assert_eq!(
                error.err().map(|error| error.message),
                Some(expected.to_owned())
            );
        });
    }
}
