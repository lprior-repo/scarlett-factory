//! Native GitHub and GitLab webhook verification and event acknowledgment.

use axum::body::{Body, Bytes, to_bytes};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode, request::Parts};
use axum::response::Response;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use super::{Original, native_json, original};
use mastra_contracts::gitlab_webhook_metadata::normalize_gitlab_webhook_metadata;
use mastra_contracts::gitlab_webhook_request::{
    GitLabWebhookHeaders, GitLabWebhookRequestError, ParsedGitLabWebhook, parse_gitlab_webhook,
};

const WEBHOOK_BODY_LIMIT: usize = 10 * 1024 * 1024;
const GITHUB_EVENTS: [&str; 6] = [
    "issues",
    "issue_comment",
    "pull_request",
    "pull_request_review",
    "pull_request_review_comment",
    "push",
];

pub(super) async fn github(State(original): State<Original>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let secret = environment_secret("GITHUB_APP_WEBHOOK_SECRET")
        .trim()
        .to_owned();
    let body = match to_bytes(body, WEBHOOK_BODY_LIMIT).await {
        Ok(body) => body,
        Err(_) => {
            return error_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Request body too large",
                &parts.headers,
            );
        }
    };
    match parse_github(&secret, &parts.headers, &body) {
        Ok((event, delivery, payload)) if GITHUB_EVENTS.contains(&event.as_str()) => {
            let metadata = normalize_github_webhook_metadata(&event, &delivery, &payload);
            eprintln!("[GitHub Webhook] {metadata}");
            route_to_ingress(original, parts, body).await
        }
        Ok(_) => response(
            StatusCode::ACCEPTED,
            json!({"ok":true,"ignored":true}),
            &parts.headers,
        ),
        Err((status, body)) => response(status, body, &parts.headers),
    }
}

pub(super) async fn gitlab(State(original): State<Original>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let secret = environment_secret("GITLAB_WEBHOOK_SECRET");
    let body = match to_bytes(body, WEBHOOK_BODY_LIMIT).await {
        Ok(body) => body,
        Err(_) => {
            return error_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Request body too large",
                &parts.headers,
            );
        }
    };
    match parse_gitlab(&secret, &parts.headers, &body) {
        Ok(event) if gitlab_event_supported(&event) => {
            let metadata = normalize_gitlab_webhook_metadata(&json!({
                "event": &event.event,
                "payload": &event.payload,
            }));
            eprintln!(
                "[GitLab Webhook] {metadata} deliveryId={}",
                event.delivery_id
            );
            route_to_ingress(original, parts, body).await
        }
        Ok(_) => response(
            StatusCode::ACCEPTED,
            json!({"ok":true,"ignored":true}),
            &parts.headers,
        ),
        Err(error) => response(
            gitlab_error_status(error),
            json!({"error":error.code(),"message":error.message()}),
            &parts.headers,
        ),
    }
}

pub(super) async fn proxy_or_unavailable(original: Original, request: Request) -> Response {
    if let Some(response) = disabled_response(&original, request.headers()) {
        return response;
    }
    original::proxy(State(original), request).await
}

async fn route_to_ingress(original: Original, parts: Parts, body: Bytes) -> Response {
    proxy_or_unavailable(original, Request::from_parts(parts, Body::from(body))).await
}

fn disabled_response(original: &Original, headers: &HeaderMap) -> Option<Response> {
    matches!(original, Original::Disabled).then(|| {
        native_json(
            StatusCode::NOT_IMPLEMENTED,
            json!({"error":"native_route_unavailable"}),
            headers,
        )
    })
}

fn error_response(status: StatusCode, message: &str, headers: &HeaderMap) -> Response {
    response(
        status,
        json!({"error":"bad_request","message":message}),
        headers,
    )
}

fn parse_github(
    secret: &str,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<(String, String, Value), (StatusCode, Value)> {
    if secret.is_empty() {
        return Err((
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized","message":"GitHub webhook secret is not configured"}),
        ));
    }
    let event = header_text(headers, "x-github-event");
    let delivery = header_text(headers, "x-github-delivery");
    let signature = header_text(headers, "x-hub-signature-256");
    let Some(event) = nonempty(event) else {
        return Err((
            StatusCode::BAD_REQUEST,
            json!({"error":"bad_request","message":"Missing x-github-event header"}),
        ));
    };
    let Some(delivery) = nonempty(delivery) else {
        return Err((
            StatusCode::BAD_REQUEST,
            json!({"error":"bad_request","message":"Missing x-github-delivery header"}),
        ));
    };
    let Some(signature) = nonempty(signature) else {
        return Err((
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized","message":"Missing x-hub-signature-256 header"}),
        ));
    };
    let body = body
        .strip_prefix(b"\xef\xbb\xbf")
        .map_or(body, std::convert::identity);
    let body_text = String::from_utf8_lossy(body);
    if !verify_signature(body_text.as_bytes(), signature, secret) {
        return Err((
            StatusCode::UNAUTHORIZED,
            json!({"error":"unauthorized","message":"Invalid GitHub webhook signature"}),
        ));
    }
    let payload: Value = serde_json::from_str(&body_text).map_err(|_| {
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"bad_request","message":"Malformed JSON payload"}),
        )
    })?;
    if !payload.is_object() {
        return Err((
            StatusCode::BAD_REQUEST,
            json!({"error":"bad_request","message":"Payload must be a JSON object"}),
        ));
    }
    Ok((event.to_owned(), delivery.to_owned(), payload))
}

fn parse_gitlab(
    secret: &str,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<ParsedGitLabWebhook, GitLabWebhookRequestError> {
    let text = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    parse_gitlab_webhook(
        secret,
        GitLabWebhookHeaders {
            event: text("x-gitlab-event"),
            token: text("x-gitlab-token"),
            webhook_id: text("webhook-id"),
            idempotency_key: text("idempotency-key"),
            gitlab_webhook_uuid: text("x-gitlab-webhook-uuid"),
            gitlab_event_uuid: text("x-gitlab-event-uuid"),
            instance: text("x-gitlab-instance"),
        },
        body,
    )
}

fn verify_signature(body: &[u8], signature: &str, secret: &str) -> bool {
    let Some(hex) = signature.strip_prefix("sha256=") else {
        return false;
    };
    if hex.len() != 64 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return false;
    }
    let mut key = [0_u8; 64];
    let secret = secret.as_bytes();
    if secret.len() > key.len() {
        key[..32].copy_from_slice(&Sha256::digest(secret));
    } else {
        key[..secret.len()].copy_from_slice(secret);
    }
    let mut inner = [0x36_u8; 64];
    let mut outer = [0x5c_u8; 64];
    inner
        .iter_mut()
        .zip(key)
        .for_each(|(pad, byte)| *pad ^= byte);
    outer
        .iter_mut()
        .zip(key)
        .for_each(|(pad, byte)| *pad ^= byte);
    let mut inner_hash = Sha256::new();
    inner_hash.update(inner);
    inner_hash.update(body);
    let mut outer_hash = Sha256::new();
    outer_hash.update(outer);
    outer_hash.update(inner_hash.finalize());
    let expected = outer_hash.finalize();
    let received: [u8; 32] = std::array::from_fn(|index| {
        let pair = &hex.as_bytes()[index * 2..index * 2 + 2];
        let digit = |byte: u8| {
            if byte.is_ascii_digit() {
                byte - b'0'
            } else {
                byte.to_ascii_lowercase() - b'a' + 10
            }
        };
        digit(pair[0]) * 16 + digit(pair[1])
    });
    bool::from(received.as_slice().ct_eq(expected.as_ref()))
}

fn gitlab_event_supported(event: &ParsedGitLabWebhook) -> bool {
    ["Issue Hook", "Note Hook", "Merge Request Hook", "Push Hook"].contains(&event.event.as_str())
}
fn normalize_github_webhook_metadata(event: &str, delivery: &str, payload: &Value) -> Value {
    let repository = payload.get("repository").and_then(Value::as_object);
    let issue = payload.get("issue").and_then(Value::as_object);
    let pull_request = payload.get("pull_request").and_then(Value::as_object);
    let sender = payload.get("sender").and_then(Value::as_object);
    let installation = payload.get("installation").and_then(Value::as_object);
    let issue_pull_request = issue
        .and_then(|value| value.get("pull_request"))
        .and_then(Value::as_object);
    let pull_request_number = pull_request
        .and_then(|value| value.get("number"))
        .filter(|value| finite_number(value))
        .cloned()
        .or_else(|| {
            (event == "issue_comment" && issue_pull_request.is_some())
                .then(|| {
                    issue
                        .and_then(|value| value.get("number"))
                        .filter(|value| finite_number(value))
                        .cloned()
                })
                .flatten()
        });
    let mut metadata = Map::new();
    metadata.insert("event".to_owned(), Value::String(event.to_owned()));
    metadata.insert("deliveryId".to_owned(), Value::String(delivery.to_owned()));
    insert_metadata(
        &mut metadata,
        "action",
        payload.get("action").and_then(nonempty_string),
    );
    insert_metadata(
        &mut metadata,
        "repository",
        repository
            .and_then(|value| value.get("full_name"))
            .and_then(nonempty_string),
    );
    insert_metadata(
        &mut metadata,
        "repositoryId",
        repository
            .and_then(|value| value.get("id"))
            .filter(|value| finite_number(value))
            .cloned(),
    );
    insert_metadata(
        &mut metadata,
        "issueNumber",
        issue
            .and_then(|value| value.get("number"))
            .filter(|value| finite_number(value))
            .cloned(),
    );
    insert_metadata(&mut metadata, "pullRequestNumber", pull_request_number);
    insert_metadata(
        &mut metadata,
        "sender",
        sender
            .and_then(|value| value.get("login"))
            .and_then(nonempty_string),
    );
    insert_metadata(
        &mut metadata,
        "senderType",
        sender
            .and_then(|value| value.get("type"))
            .and_then(nonempty_string),
    );
    insert_metadata(
        &mut metadata,
        "installationId",
        installation
            .and_then(|value| value.get("id"))
            .filter(|value| finite_number(value))
            .cloned(),
    );
    Value::Object(metadata)
}

fn insert_metadata<T>(metadata: &mut Map<String, Value>, key: &str, value: Option<T>)
where
    T: Into<Value>,
{
    if let Some(value) = value {
        metadata.insert(key.to_owned(), value.into());
    }
}

fn nonempty_string(value: &Value) -> Option<&str> {
    value.as_str().filter(|value| !value.is_empty())
}

fn finite_number(value: &Value) -> bool {
    value
        .as_number()
        .and_then(|number| number.as_f64())
        .is_some_and(f64::is_finite)
}
fn environment_secret(name: &str) -> String {
    std::env::var_os(name).map_or_else(String::new, |secret| secret.to_string_lossy().into_owned())
}

fn gitlab_error_status(error: GitLabWebhookRequestError) -> StatusCode {
    match error.status() {
        401 => StatusCode::UNAUTHORIZED,
        _ => StatusCode::BAD_REQUEST,
    }
}

fn header_text<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

fn nonempty(value: Option<&str>) -> Option<&str> {
    value
        .map(|value| {
            value.trim_matches(|character: char| {
                character.is_whitespace() || character == '\u{feff}'
            })
        })
        .filter(|value| !value.is_empty())
}

fn response(status: StatusCode, body: Value, headers: &HeaderMap) -> Response {
    native_json(status, body, headers)
}
#[cfg(test)]
mod tests {
    use axum::body::{Body, to_bytes};
    use axum::extract::Request;
    use axum::http::StatusCode;
    use serde_json::{Value, json};

    use crate::original::Original;

    use super::proxy_or_unavailable;

    #[tokio::test]
    async fn disabled_original_returns_native_unavailable_response()
    -> Result<(), Box<dyn std::error::Error>> {
        let response = proxy_or_unavailable(Original::Disabled, Request::new(Body::empty())).await;
        assert_eq!(response.status(), StatusCode::NOT_IMPLEMENTED);
        let body = to_bytes(response.into_body(), 1_024).await?;
        assert_eq!(
            serde_json::from_slice::<Value>(&body)?,
            json!({"error":"native_route_unavailable"})
        );
        Ok(())
    }
}
