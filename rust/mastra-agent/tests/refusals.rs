//! Refusal paths of the review and environment gates: each refusal names the field and the
//! exact message the original returns, and nothing is posted.

use mastra_agent::environment_repository::outside_environment_message;
use mastra_agent::review_verdict::{
    ReviewInputIssue, ReviewedHead, review_input_issues, reviewed_head_mismatch,
};

const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

#[test]
fn request_changes_without_body_is_refused() {
    let issues = review_input_issues("request-changes", Some("   "), None);
    assert_eq!(
        issues,
        vec![ReviewInputIssue {
            path: "body",
            message: "request-changes and comment reviews require a body.".to_owned(),
        }]
    );
}

#[test]
fn approve_without_body_is_accepted() {
    assert!(review_input_issues("approve", None, None).is_empty());
}

#[test]
fn commit_id_must_match_reviewed_head() {
    let body = format!("Reviewed head: {SHA}\nLooks good");
    let issues = review_input_issues(
        "comment",
        Some(&body),
        Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"),
    );
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].path, "commitId");
    assert!(
        issues[0]
            .message
            .starts_with("Review body says \"Reviewed head: aaaa")
    );
}

#[test]
fn commit_id_matching_reviewed_head_is_accepted_case_insensitively() {
    let body = format!("Reviewed head: {SHA}\nLooks good");
    assert!(review_input_issues("comment", Some(&body), Some(&SHA.to_uppercase())).is_empty());
}

#[test]
fn conflicting_reviewed_head_lines_are_refused() {
    let body = format!("Reviewed head: {SHA}\nReviewed head: {}", "c".repeat(40));
    let issues = review_input_issues("approve", Some(&body), None);
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0].path, "body");
}

#[test]
fn reviewed_head_must_match_change_request_head() {
    let mismatch = reviewed_head_mismatch(SHA, Some(&"b".repeat(40))).unwrap_or_default();
    assert!(mismatch.contains("but the current change-request head is bbbb"));
    assert_eq!(reviewed_head_mismatch(SHA, Some(&SHA.to_uppercase())), None);
    assert_eq!(reviewed_head_mismatch(SHA, None), None);
}

#[test]
fn absent_reviewed_head_has_no_head_checks() {
    assert_eq!(
        mastra_agent::review_verdict::reviewed_head_from_body(Some("no head here")),
        ReviewedHead::Absent
    );
}

#[test]
fn outside_environment_refusal_lists_valid_repositories() {
    let valid = vec!["acme/widgets".to_owned(), "acme/tools".to_owned()];
    assert_eq!(
        outside_environment_message("other/repo", &valid),
        "Repository 'other/repo' is not in this Factory's environment. Valid repositories: acme/widgets, acme/tools."
    );
}
