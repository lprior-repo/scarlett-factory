#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]
//! Replays fixtures captured from the original JS
//! (`integrations/github/review-status-comment.js`). Capture method:
//! `tests/capture_review_status_comment.mjs` (run under the pinned node oracle with
//! `TZ=UTC`). Every rendered markdown byte, parsed state field, supersession decision
//! and predicate result is the original's; the Rust port must reproduce them exactly.

use factory_github::review_status_comment::{
    ReviewStatusState, ReviewStatusView, gif_alt_text, is_session_url, parse_review_status_state,
    render_review_status_comment, supersedes_review_status,
};
use serde_json::Value;

const FIXTURES: &str = include_str!("fixtures/review_status_comment.jsonl");

#[test]
fn gif_alt_text_replays_original() {
    for line in FIXTURES
        .lines()
        .filter(|line| line.contains(r#""op":"gifAltText""#))
    {
        let case: Value = serde_json::from_str(line).expect("fixture json");
        assert_eq!(
            gif_alt_text(case["input"].as_str().expect("string input")),
            case["expected"].as_str().expect("string expected"),
            "{case}"
        );
    }
}

#[test]
fn is_session_url_replays_original() {
    for line in FIXTURES
        .lines()
        .filter(|line| line.contains(r#""op":"isSessionUrl""#))
    {
        let case: Value = serde_json::from_str(line).expect("fixture json");
        assert_eq!(
            is_session_url(case["input"].as_str().expect("string input")),
            case["expected"].as_bool().expect("bool expected"),
            "{case}"
        );
    }
}

#[test]
fn render_review_status_comment_replays_original() {
    for line in FIXTURES
        .lines()
        .filter(|line| line.contains(r#""op":"render""#))
    {
        let case: Value = serde_json::from_str(line).expect("fixture json");
        let view: ReviewStatusView =
            serde_json::from_value(case["input"].clone()).expect("view input");
        assert_eq!(
            render_review_status_comment(&view),
            case["expected"].as_str().expect("string expected"),
            "{case}"
        );
    }
}

#[test]
fn parse_review_status_state_replays_original() {
    for line in FIXTURES
        .lines()
        .filter(|line| line.contains(r#""op":"parse""#))
    {
        let case: Value = serde_json::from_str(line).expect("fixture json");
        let actual = parse_review_status_state(case["input"].as_str());
        match &case["expected"] {
            Value::Null => assert!(actual.is_none(), "{case}"),
            expected => {
                let expected_state: ReviewStatusState =
                    serde_json::from_value(expected.clone()).expect("state expected");
                assert_eq!(actual.as_ref(), Some(&expected_state), "{case}");
            }
        }
    }
}

#[test]
fn supersedes_review_status_replays_original() {
    for line in FIXTURES
        .lines()
        .filter(|line| line.contains(r#""op":"supersedes""#))
    {
        let case: Value = serde_json::from_str(line).expect("fixture json");
        let existing: Option<ReviewStatusState> =
            serde_json::from_value(case["input"]["existing"].clone()).expect("existing input");
        let next: ReviewStatusState =
            serde_json::from_value(case["input"]["next"].clone()).expect("next input");
        assert_eq!(
            supersedes_review_status(existing.as_ref(), &next),
            case["expected"].as_bool().expect("bool expected"),
            "{case}"
        );
    }
}
