use hmac::{Hmac, KeyInit, Mac};
use sha2_modern::Sha256;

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
    if timestamp.is_empty() || !timestamp.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    let Ok(timestamp_secs) = timestamp.parse::<i64>() else {
        return false;
    };
    let skew = now_secs - timestamp_secs as f64;
    if !now_secs.is_finite()
        || !skew.is_finite()
        || skew.abs() > MAX_SKEW_SECS
        || signing_secret.is_empty()
    {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn sign(secret: &str, timestamp: &str, body: &str) -> String {
        let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
        mac.update(format!("v0:{timestamp}:{body}").as_bytes());
        format!("v0={}", hex(&mac.finalize().into_bytes()))
    }

    const SECRET: &str = "test-secret";
    const NOW: f64 = 1_700_000_000.0;
    const TS: &str = "1700000000";
    const BODY: &str = "payload=hello";

    #[test]
    fn valid_signature_is_accepted() {
        let sig = sign(SECRET, TS, BODY);
        assert!(verify_slack_request(SECRET, TS, BODY, &sig, NOW));
        assert_eq!(
            verify_request(SECRET, Some(TS), BODY, Some(&sig), NOW),
            Ok(())
        );
    }

    #[test]
    fn wrong_body_is_rejected() {
        let sig = sign(SECRET, TS, BODY);
        assert!(!verify_slack_request(SECRET, TS, "payload=evil", &sig, NOW));
    }

    #[test]
    fn wrong_secret_is_rejected() {
        let sig = sign("other-secret", TS, BODY);
        assert!(!verify_slack_request(SECRET, TS, BODY, &sig, NOW));
    }

    #[test]
    fn tampered_signature_is_rejected() {
        let sig = sign(SECRET, TS, BODY);
        let mut chars: Vec<char> = sig.chars().collect();
        let last = chars.len() - 1;
        chars[last] = if chars[last] == '0' { '1' } else { '0' };
        let tampered: String = chars.into_iter().collect();
        assert_ne!(tampered, sig);
        assert!(!verify_slack_request(SECRET, TS, BODY, &tampered, NOW));
    }

    #[test]
    fn missing_headers_are_refused_as_missing() {
        let sig = sign(SECRET, TS, BODY);
        assert_eq!(
            verify_request(SECRET, None, BODY, Some(&sig), NOW),
            Err(SignatureRefusal::MissingHeaders)
        );
        assert_eq!(
            verify_request(SECRET, Some(TS), BODY, None, NOW),
            Err(SignatureRefusal::MissingHeaders)
        );
        assert_eq!(
            verify_request(SECRET, Some(""), BODY, Some(&sig), NOW),
            Err(SignatureRefusal::MissingHeaders)
        );
        assert_eq!(
            verify_request(SECRET, Some(TS), BODY, Some(""), NOW),
            Err(SignatureRefusal::MissingHeaders)
        );
    }

    #[test]
    fn stale_timestamp_beyond_skew_is_invalid() {
        let sig = sign(SECRET, TS, BODY);
        let late = NOW + MAX_SKEW_SECS + 1.0;
        assert_eq!(
            verify_request(SECRET, Some(TS), BODY, Some(&sig), late),
            Err(SignatureRefusal::Invalid)
        );
        let early = NOW - MAX_SKEW_SECS - 1.0;
        assert_eq!(
            verify_request(SECRET, Some(TS), BODY, Some(&sig), early),
            Err(SignatureRefusal::Invalid)
        );
    }

    #[test]
    fn timestamp_at_exact_skew_boundary_is_accepted() {
        let sig = sign(SECRET, TS, BODY);
        assert!(verify_slack_request(
            SECRET,
            TS,
            BODY,
            &sig,
            NOW + MAX_SKEW_SECS
        ));
        assert!(verify_slack_request(
            SECRET,
            TS,
            BODY,
            &sig,
            NOW - MAX_SKEW_SECS
        ));
    }

    #[test]
    fn future_timestamp_beyond_skew_is_invalid() {
        let future_ts = format!("{}", NOW as i64 + 400);
        let sig = sign(SECRET, &future_ts, BODY);
        assert!(!verify_slack_request(SECRET, &future_ts, BODY, &sig, NOW));
    }

    #[test]
    fn non_numeric_timestamp_is_rejected() {
        for bad in ["17o000000", "1e9", "+123", "-123", " 123"] {
            assert!(
                !verify_slack_request(SECRET, bad, BODY, "v0=0", NOW),
                "timestamp {bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn empty_timestamp_is_rejected() {
        assert!(!verify_slack_request(SECRET, "", BODY, "v0=0", NOW));
    }

    #[test]
    fn empty_signing_secret_is_rejected() {
        let sig = sign("", TS, BODY);
        assert!(!verify_slack_request("", TS, BODY, &sig, NOW));
    }

    #[test]
    fn non_v0_prefixed_signature_is_rejected() {
        let sig = sign(SECRET, TS, BODY);
        let bare = sig.strip_prefix("v0=").unwrap().to_owned();
        assert!(!verify_slack_request(SECRET, TS, BODY, &bare, NOW));
    }

    #[test]
    fn signature_of_different_length_is_rejected() {
        assert!(!verify_slack_request(SECRET, TS, BODY, "v0=abc", NOW));
        assert!(!verify_slack_request(SECRET, TS, BODY, "", NOW));
    }

    #[test]
    fn non_finite_now_is_rejected() {
        let sig = sign(SECRET, TS, BODY);
        assert!(!verify_slack_request(SECRET, TS, BODY, &sig, f64::NAN));
        assert!(!verify_slack_request(SECRET, TS, BODY, &sig, f64::INFINITY));
    }

    #[test]
    fn empty_body_is_signed_and_accepted() {
        let sig = sign(SECRET, TS, "");
        assert!(verify_slack_request(SECRET, TS, "", &sig, NOW));
    }

    #[test]
    fn constant_time_eq_matches_only_equal_slices() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"ab"));
        assert!(constant_time_eq(b"", b""));
    }
}
