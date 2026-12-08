#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]
//! Replays `fixtures/slack_signature.jsonl`, captured from the original JS
//! `verifySlackRequest` (`@mastra/slack/dist/index.js`). Capture method:
//! `tests/capture/signature.mjs`.

use factory_slack::signature::{SignatureRefusal, verify_request, verify_slack_request};
use serde_json::Value;

const FIXTURES: &str = include_str!("fixtures/slack_signature.jsonl");

fn text<'a>(input: &'a Value, key: &str) -> &'a str {
    input[key].as_str().unwrap()
}

#[test]
fn verify_slack_request_matches_captured_js() {
    let mut mismatches = Vec::new();
    let mut cases = 0;
    for line in FIXTURES.lines().filter(|line| !line.trim().is_empty()) {
        let case: Value = serde_json::from_str(line).unwrap();
        let input = &case["input"];
        let now_secs = (input["nowMs"].as_f64().unwrap() / 1000.0).floor();
        let actual = verify_slack_request(
            text(input, "signingSecret"),
            text(input, "timestamp"),
            text(input, "body"),
            text(input, "signature"),
            now_secs,
        );
        cases += 1;
        if Some(actual) != case["expected"].as_bool() {
            mismatches.push(case["name"].as_str().unwrap().to_owned());
        }
    }
    assert_eq!(cases, 14, "fixture count");
    assert!(mismatches.is_empty(), "mismatched cases: {mismatches:?}");
}

#[test]
fn missing_headers_are_refused_before_verification() {
    let now = 1_700_000_000.0;
    assert_eq!(
        verify_request("s", None, "b", Some("v0=x"), now),
        Err(SignatureRefusal::MissingHeaders)
    );
    assert_eq!(
        verify_request("s", Some("1700000000"), "b", Some(""), now),
        Err(SignatureRefusal::MissingHeaders)
    );
    assert_eq!(
        verify_request("s", Some(""), "b", Some("v0=x"), now),
        Err(SignatureRefusal::MissingHeaders)
    );
}

#[test]
fn wrong_secret_is_refused_as_invalid_not_missing() {
    let now = 1_700_000_000.0;
    let signature = verify_request("s", Some("1700000000"), "b", Some("v0=x"), now);
    assert_eq!(signature, Err(SignatureRefusal::Invalid));
}

#[test]
fn truncated_valid_signature_is_refused() {
    let case: Value = serde_json::from_str(FIXTURES.lines().next().unwrap()).unwrap();
    let input = &case["input"];
    let now_secs = (input["nowMs"].as_f64().unwrap() / 1000.0).floor();
    let signature = text(input, "signature");
    let truncated = &signature[..signature.len() - 1];
    assert!(!verify_slack_request(
        text(input, "signingSecret"),
        text(input, "timestamp"),
        text(input, "body"),
        truncated,
        now_secs,
    ));
}
