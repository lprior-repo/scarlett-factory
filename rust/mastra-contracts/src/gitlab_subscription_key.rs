//! Pure GitLab merge-request subscription key and URL helpers.

use crate::js_whitespace;

/// Trims JavaScript whitespace, lowercases the host, and removes one final dot.
pub fn normalize_subscription_host(host: &str) -> String {
    let trimmed = host.trim_matches(js_whitespace).to_lowercase();
    match trimmed.strip_suffix('.') {
        Some(host) => host.to_owned(),
        None => trimmed,
    }
}

/// Builds the storage key for a GitLab merge-request subscription.
pub fn merge_request_target_key(host: &str, project_id: &str, change_request_id: &str) -> String {
    format!(
        "change-request:gitlab:{}:{project_id}:{change_request_id}",
        normalize_subscription_host(host)
    )
}

/// Builds the public GitLab merge-request URL, preserving project path casing.
pub fn merge_request_url(
    host: &str,
    project_path: &str,
    change_request_id: impl std::fmt::Display,
) -> String {
    format!(
        "https://{}/{}/-/merge_requests/{change_request_id}",
        normalize_subscription_host(host),
        project_path.trim_matches('/')
    )
}

#[cfg(test)]
mod tests {
    use super::{merge_request_target_key, merge_request_url, normalize_subscription_host};

    #[test]
    fn normalizes_javascript_whitespace_case_and_one_trailing_dot() {
        assert_eq!(
            normalize_subscription_host("\u{feff}\tGitLab.Example.\u{2003}"),
            "gitlab.example"
        );
        assert_eq!(normalize_subscription_host("host.."), "host.");
        assert_eq!(normalize_subscription_host("\u{00a0}"), "");
    }

    #[test]
    fn target_key_normalizes_only_host_and_preserves_identifiers() {
        assert_eq!(
            merge_request_target_key(" GitLab.Example. ", "Group/Project", "042"),
            "change-request:gitlab:gitlab.example:Group/Project:042"
        );
    }

    #[test]
    fn url_trims_boundary_slashes_and_preserves_nested_path_casing() {
        assert_eq!(
            merge_request_url(" GITLAB.Example. ", "///Group/SubProject///", "17"),
            "https://gitlab.example/Group/SubProject/-/merge_requests/17"
        );
        assert_eq!(
            merge_request_url("gitlab.example", "///", "1"),
            "https://gitlab.example//-/merge_requests/1"
        );
        assert_eq!(
            merge_request_url("gitlab.example", "Group/Project", 17),
            "https://gitlab.example/Group/Project/-/merge_requests/17"
        );
    }
}
