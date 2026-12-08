//! Slack request signature verification (`verifySlackRequest` in
//! `@mastra/slack/dist/index.js`, and the header checks at the top of
//! `#handleEvent` / `#handleSlashCommand` in the same file).

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

use crate::js::js_parse_int10;

/// Requests older or newer than this many seconds are refused (replay guard).
pub const MAX_SKEW_SECS: f64 = 300.0;

/// Why a signed Slack request was refused before its body was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureRefusal {
    /// `x-slack-request-timestamp` or `x-slack-signature` absent or empty (401 "Missing signature headers").
    MissingHeaders,
    /// Stale timestamp, wrong version prefix, or HMAC mismatch (401 "Invalid signature").
    Invalid,
}

/// Mirrors the route order: missing headers are checked before verification.
pub fn verify_request(
    signing_secret: &str,
    timestamp: Option<&str>,
    body: &str,
    signature: Option<&str>,
    now_secs: f64,
) -> Result<(), SignatureRefusal> {
    let (Some(timestamp), Some(signature)) = (
        timestamp.filter(|value| !value.is_empty()),
        signature.filter(|value| !value.is_empty()),
    ) else {
        return Err(SignatureRefusal::MissingHeaders);
    };
    if verify_slack_request(signing_secret, timestamp, body, signature, now_secs) {
        Ok(())
    } else {
        Err(SignatureRefusal::Invalid)
    }
}

/// `verifySlackRequest`. `now_secs` is `Math.floor(Date.now() / 1000)`. A
/// timestamp that does not parse yields `NaN`, which passes the freshness test
/// (the JS compares with `>`), exactly as the original does.
pub fn verify_slack_request(
    signing_secret: &str,
    timestamp: &str,
    body: &str,
    signature: &str,
    now_secs: f64,
) -> bool {
    if (now_secs - js_parse_int10(timestamp)).abs() > MAX_SKEW_SECS {
        return false;
    }
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(signing_secret.as_bytes()) else {
        return false;
    };
    mac.update(format!("v0:{timestamp}:{body}").as_bytes());
    let digest = mac.finalize().into_bytes();
    let expected = format!("v0={}", hex(&digest));
    constant_time_eq(signature.as_bytes(), expected.as_bytes())
}

/// `timingSafeEqual` over UTF-8 bytes; differing lengths refuse (JS throws, caught as `false`).
fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right)
        .fold(0_u8, |acc, (a, b)| acc | (a ^ b))
        == 0
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
