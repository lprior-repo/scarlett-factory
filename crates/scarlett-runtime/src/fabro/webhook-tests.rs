use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderValue};
use hmac::{Hmac, KeyInit, Mac};
use sha2_modern::Sha256;

use super::{decode_hex, receive, verify_signature};

fn signature(secret: &str, body: &[u8]) -> String {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body);
    let bytes = mac.finalize().into_bytes();
    let mut encoded = String::with_capacity(71);
    encoded.push_str("sha256=");
    for byte in bytes {
        use std::fmt::Write as _;
        write!(encoded, "{byte:02x}").unwrap();
    }
    encoded
}

#[tokio::test]
async fn accepts_valid_raw_body_signature() {
    let body = Bytes::from_static(br#"{"action":"opened"}"#);
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-hub-signature-256",
        HeaderValue::from_str(&signature("secret", &body)).unwrap(),
    );
    assert_eq!(receive("secret", &headers, body).await.status(), 200);
}

#[tokio::test]
async fn rejects_missing_bad_and_body_mismatched_signatures() {
    let body = Bytes::from_static(b"payload");
    for headers in [
        HeaderMap::new(),
        {
            let mut headers = HeaderMap::new();
            headers.insert("x-hub-signature-256", HeaderValue::from_static("sha256=00"));
            headers
        },
        {
            let mut headers = HeaderMap::new();
            headers.insert(
                "x-hub-signature-256",
                HeaderValue::from_str(&signature("secret", b"other")).unwrap(),
            );
            headers
        },
    ] {
        assert_eq!(
            receive("secret", &headers, body.clone()).await.status(),
            401
        );
    }
}

#[tokio::test]
async fn accepts_duplicate_delivery_independently() {
    let body = Bytes::from_static(b"same delivery");
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-hub-signature-256",
        HeaderValue::from_str(&signature("secret", &body)).unwrap(),
    );
    for _ in 0..2 {
        assert_eq!(
            receive("secret", &headers, body.clone()).await.status(),
            200
        );
    }
}

#[test]
fn hex_decoder_is_strict_lowercase_sha256() {
    let valid = format!("00ff10{}", "00".repeat(29));
    let mut expected = vec![0, 255, 16];
    expected.resize(32, 0);
    assert_eq!(decode_hex(&valid).as_deref(), Some(expected.as_slice()));
    for invalid in [
        "",
        "0",
        "GG",
        "AA",
        "000",
        &"00".repeat(31),
        &"00".repeat(33),
    ] {
        assert_eq!(decode_hex(invalid), None);
    }
}

#[test]
fn verifier_rejects_empty_secret_and_malformed_prefix() {
    assert!(!verify_signature("", b"body", &signature("", b"body")));
    assert!(!verify_signature("secret", b"body", "sha1=abcd"));
}
