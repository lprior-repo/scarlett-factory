//! Pull-request approval eligibility for Scarlett's merge worker.

#![forbid(unsafe_code)]

/// Port of `approvesCurrentHead` (`scripts/review-approval/eligibility.ts:1`).
pub fn approves_current_head(
    review_verdict: Option<String>,
    open_pull_request_number: Option<f64>,
    reviewed_pull_request_number: Option<f64>,
    reviewed_head_sha: Option<String>,
    pull_request_head_sha: Option<String>,
    stages: Vec<String>,
) -> Result<bool, String> {
    Ok(review_verdict.as_deref() == Some("approve")
        && open_pull_request_number.is_some()
        && open_pull_request_number == reviewed_pull_request_number
        && reviewed_head_sha
            .as_deref()
            .zip(pull_request_head_sha.as_deref())
            .is_some_and(|(reviewed, current)| same_head(reviewed, current))
        && !stages
            .iter()
            .any(|stage| matches!(stage.as_str(), "done" | "canceled")))
}

fn same_head(reviewed: &str, current: &str) -> bool {
    if reviewed.is_ascii() && current.is_ascii() {
        reviewed.eq_ignore_ascii_case(current)
    } else {
        reviewed.to_lowercase() == current.to_lowercase()
    }
}

#[cfg(test)]
mod tests {
    use super::approves_current_head;

    #[test]
    fn accepts_matching_current_approval_regardless_of_sha_case() {
        assert_eq!(
            approves_current_head(
                Some("approve".into()),
                Some(47.0),
                Some(47.0),
                Some("A00Ba1".into()),
                Some("a00ba1".into()),
                vec!["pr-review".into()],
            ),
            Ok(true),
        );
    }

    #[test]
    fn rejects_stale_review_and_terminal_cards() {
        for (reviewed_number, current_head, stage) in [
            (48.0, "a00ba1", "pr-review"),
            (47.0, "a00ba2", "pr-review"),
            (47.0, "a00ba1", "done"),
            (47.0, "a00ba1", "canceled"),
        ] {
            assert_eq!(
                approves_current_head(
                    Some("approve".into()),
                    Some(47.0),
                    Some(reviewed_number),
                    Some("a00ba1".into()),
                    Some(current_head.into()),
                    vec![stage.into()],
                ),
                Ok(false),
            );
        }
    }
}
