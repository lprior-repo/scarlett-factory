use std::sync::Mutex;

use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use futures_util::future::BoxFuture;
use hmac::{Hmac, KeyInit, Mac};
use sha2_modern::Sha256;

use super::{
    GithubWebhookPorts, GithubWebhookProject, MAX_WEBHOOK_BODY_BYTES, WebhookError, receive,
    verify_signature,
};

#[derive(Default)]
struct FakePorts {
    project: Option<GithubWebhookProject>,
    lookups: Mutex<Vec<(String, String)>>,
    deliveries: Mutex<Vec<(GithubWebhookProject, String)>>,
}

impl FakePorts {
    fn known() -> Self {
        Self {
            project: Some(GithubWebhookProject {
                org_id: "org-1".to_owned(),
                project_id: "project-1".to_owned(),
            }),
            ..Self::default()
        }
    }
}

impl GithubWebhookPorts for FakePorts {
    fn project_for_repository<'a>(
        &'a self,
        owner: &'a str,
        repo: &'a str,
    ) -> BoxFuture<'a, Result<Option<GithubWebhookProject>, WebhookError>> {
        self.lookups
            .lock()
            .unwrap()
            .push((owner.to_owned(), repo.to_owned()));
        let project = self.project.clone();
        Box::pin(async move { Ok(project) })
    }

    fn record_delivery<'a>(
        &'a self,
        project: &'a GithubWebhookProject,
        delivery_id: &'a str,
    ) -> BoxFuture<'a, Result<bool, WebhookError>> {
        let recorded = {
            let mut deliveries = self.deliveries.lock().unwrap();
            if deliveries.iter().any(|(recorded_project, recorded_id)| {
                recorded_project == project && recorded_id == delivery_id
            }) {
                false
            } else {
                deliveries.push((project.clone(), delivery_id.to_owned()));
                true
            }
        };
        Box::pin(async move { Ok(recorded) })
    }
}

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

fn headers(secret: &str, body: &[u8], delivery_id: Option<&str>) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-hub-signature-256",
        HeaderValue::from_str(&signature(secret, body)).unwrap(),
    );
    if let Some(delivery_id) = delivery_id {
        headers.insert(
            "x-github-delivery",
            HeaderValue::from_str(delivery_id).unwrap(),
        );
    }
    headers
}

fn payload() -> Bytes {
    Bytes::from_static(br#"{"repository":{"full_name":"acme/widgets"}}"#)
}

#[tokio::test]
async fn accepts_valid_signature_and_records_delivery() {
    let ports = FakePorts::known();
    let body = payload();
    let response = receive(
        "secret",
        &headers("secret", &body, Some("delivery-1")),
        body,
        &ports,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        ports.lookups.lock().unwrap().as_slice(),
        &[("acme".to_owned(), "widgets".to_owned())]
    );
    assert_eq!(ports.deliveries.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn accepts_repository_owner_login_and_name() {
    let ports = FakePorts::known();
    let body = Bytes::from_static(br#"{"repository":{"owner":{"login":"acme"},"name":"widgets"}}"#);
    let response = receive(
        "secret",
        &headers("secret", &body, Some("delivery-1")),
        body,
        &ports,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(ports.deliveries.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn rejects_wrong_signature_before_lookup() {
    let ports = FakePorts::known();
    let body = payload();
    let response = receive(
        "secret",
        &headers("wrong-secret", &body, Some("delivery-1")),
        body,
        &ports,
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(ports.lookups.lock().unwrap().is_empty());
    assert!(ports.deliveries.lock().unwrap().is_empty());
}

#[tokio::test]
async fn rejects_missing_signature() {
    let ports = FakePorts::known();
    let body = payload();
    let mut headers = HeaderMap::new();
    headers.insert("x-github-delivery", HeaderValue::from_static("delivery-1"));
    let response = receive("secret", &headers, body, &ports).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(ports.lookups.lock().unwrap().is_empty());
}

#[tokio::test]
async fn rejects_oversized_body_before_lookup() {
    let ports = FakePorts::known();
    let body = Bytes::from(vec![b' '; MAX_WEBHOOK_BODY_BYTES + 1]);
    let response = receive(
        "secret",
        &headers("secret", &body, Some("delivery-1")),
        body,
        &ports,
    )
    .await;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert!(ports.lookups.lock().unwrap().is_empty());
    assert!(ports.deliveries.lock().unwrap().is_empty());
}

#[tokio::test]
async fn duplicate_delivery_is_recorded_once() {
    let ports = FakePorts::known();
    let body = payload();
    let headers = headers("secret", &body, Some("delivery-1"));
    for _ in 0..2 {
        let response = receive("secret", &headers, body.clone(), &ports).await;
        assert_eq!(response.status(), StatusCode::OK);
    }
    assert_eq!(ports.deliveries.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn unknown_repository_is_accepted_without_recording() {
    let ports = FakePorts::default();
    let body = payload();
    let response = receive(
        "secret",
        &headers("secret", &body, Some("delivery-1")),
        body,
        &ports,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(ports.lookups.lock().unwrap().len(), 1);
    assert!(ports.deliveries.lock().unwrap().is_empty());
}

#[tokio::test]
async fn rejects_tampered_body_before_lookup() {
    let ports = FakePorts::known();
    let original = payload();
    let headers = headers("secret", &original, Some("delivery-1"));
    let tampered = Bytes::from_static(br#"{"repository":{"full_name":"acme/other"}}"#);
    let response = receive("secret", &headers, tampered, &ports).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert!(ports.lookups.lock().unwrap().is_empty());
    assert!(ports.deliveries.lock().unwrap().is_empty());
}

#[tokio::test]
async fn rejects_missing_delivery_id() {
    let ports = FakePorts::known();
    let body = payload();
    let response = receive("secret", &headers("secret", &body, None), body, &ports).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(ports.lookups.lock().unwrap().is_empty());
}

#[test]
fn hex_decoder_is_strict_lowercase_sha256() {
    let valid = signature("secret", b"body");
    assert!(verify_signature("secret", b"body", &valid));
    let digest = valid.trim_start_matches("sha256=");
    for invalid in [
        "",
        "0",
        "GG",
        &digest[..63],
        &digest[..62],
        &format!("{digest}00"),
        &digest.to_ascii_uppercase(),
    ] {
        assert!(
            !verify_signature("secret", b"body", &format!("sha256={invalid}")),
            "{invalid}"
        );
    }
}

#[test]
fn verifier_rejects_empty_secret_and_malformed_prefix() {
    assert!(!verify_signature("", b"body", &signature("", b"body")));
    assert!(!verify_signature("secret", b"body", "sha1=abcd"));
}
