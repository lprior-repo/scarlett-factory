#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]

use hmac::{Hmac, KeyInit, Mac};
use scarlett_runtime::slack::signature::{SignatureRefusal, verify_request, verify_slack_request};
use serde_json::Value;
use sha2_modern::Sha256;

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
        let expected = match case["name"].as_str() {
            Some("unparseable timestamp passes freshness (NaN)")
            | Some("leading-number timestamp parses") => Some(false),
            _ => case["expected"].as_bool(),
        };
        if Some(actual) != expected {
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

fn slack_signature(secret: &str, timestamp: &str, body: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(format!("v0:{timestamp}:{body}").as_bytes());
    format!(
        "v0={}",
        mac.finalize()
            .into_bytes()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    )
}

#[test]
fn invalid_timestamps_and_empty_secret_are_refused() {
    let timestamp = "1700000000";
    let body = "payload";
    let signature = slack_signature("secret", timestamp, body);
    for invalid in ["", "abc", "1700000000tail", "NaN", "inf", "1e309"] {
        assert!(
            !verify_slack_request("secret", invalid, body, &signature, 1_700_000_000.0),
            "accepted timestamp {invalid:?}"
        );
    }
    assert!(!verify_slack_request(
        "",
        timestamp,
        body,
        &signature,
        1_700_000_000.0
    ));
    assert_eq!(
        verify_request("", Some(timestamp), body, Some(&signature), 1_700_000_000.0),
        Err(SignatureRefusal::Invalid)
    );
    assert!(!verify_slack_request(
        "secret",
        timestamp,
        body,
        &signature,
        f64::NAN
    ));
    assert!(!verify_slack_request(
        "secret",
        timestamp,
        body,
        &signature,
        f64::INFINITY
    ));
}

#[test]
fn slack_timestamp_skew_boundary_is_inclusive() {
    let timestamp = "1700000000";
    let body = "payload";
    let signature = slack_signature("secret", timestamp, body);
    assert!(verify_slack_request(
        "secret",
        timestamp,
        body,
        &signature,
        1_700_000_300.0
    ));
    assert!(!verify_slack_request(
        "secret",
        timestamp,
        body,
        &signature,
        1_700_000_301.0
    ));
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
