use hmac::{Hmac, KeyInit, Mac};
use sha2_modern::Sha256;

use crate::slack::js::js_parse_int10;

pub const MAX_SKEW_SECS: f64 = 300.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureRefusal {
    MissingHeaders,
    Invalid,
}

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
