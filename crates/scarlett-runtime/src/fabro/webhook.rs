use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use futures_util::future::BoxFuture;
use hmac::{Hmac, KeyInit, Mac};
use serde::Deserialize;
use sha2_modern::Sha256;

pub const MAX_WEBHOOK_BODY_BYTES: usize = 1024 * 1024;

type HmacSha256 = Hmac<Sha256>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GithubWebhookProject {
    pub org_id: String,
    pub project_id: String,
}

#[derive(Debug, thiserror::Error)]
pub enum WebhookError {
    #[error("GitHub webhook port failed: {0}")]
    Port(String),
}

pub trait GithubWebhookPorts: Send + Sync {
    fn project_for_repository<'a>(
        &'a self,
        owner: &'a str,
        repo: &'a str,
    ) -> BoxFuture<'a, Result<Option<GithubWebhookProject>, WebhookError>>;

    fn record_delivery<'a>(
        &'a self,
        project: &'a GithubWebhookProject,
        delivery_id: &'a str,
    ) -> BoxFuture<'a, Result<bool, WebhookError>>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WebhookOutcome {
    Accepted,
    Unauthorized,
    BadRequest,
    PayloadTooLarge,
    InternalError,
}

impl WebhookOutcome {
    fn status_code(self) -> StatusCode {
        match self {
            Self::Accepted => StatusCode::OK,
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
            Self::BadRequest => StatusCode::BAD_REQUEST,
            Self::PayloadTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            Self::InternalError => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }
}

impl IntoResponse for WebhookOutcome {
    fn into_response(self) -> Response {
        self.status_code().into_response()
    }
}

#[derive(Deserialize)]
struct WebhookPayload {
    repository: WebhookRepository,
}

#[derive(Deserialize)]
struct WebhookRepository {
    full_name: Option<String>,
    owner: Option<WebhookRepositoryOwner>,
    name: Option<String>,
}

#[derive(Deserialize)]
struct WebhookRepositoryOwner {
    login: String,
}

impl WebhookRepository {
    fn coordinates(&self) -> Option<(String, String)> {
        if let Some(full_name) = &self.full_name {
            if let Some((owner, repo)) = split_full_name(full_name) {
                return Some((owner.to_owned(), repo.to_owned()));
            }
        }
        let owner = self.owner.as_ref()?.login.as_str();
        let repo = self.name.as_deref()?;
        (!owner.is_empty() && !repo.is_empty()).then(|| (owner.to_owned(), repo.to_owned()))
    }
}

fn split_full_name(full_name: &str) -> Option<(&str, &str)> {
    let (owner, repo) = full_name.split_once('/')?;
    (!owner.is_empty() && !repo.is_empty() && !repo.contains('/')).then_some((owner, repo))
}

fn decode_hex(hex: &str) -> Option<Vec<u8>> {
    if hex.len() != 64
        || !hex
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return None;
    }
    hex.as_bytes()
        .chunks_exact(2)
        .map(|pair| {
            let high = char::from(pair[0]).to_digit(16)?;
            let low = char::from(pair[1]).to_digit(16)?;
            u8::try_from(high * 16 + low).ok()
        })
        .collect()
}

fn verify_signature(secret: &str, body: &[u8], signature_header: &str) -> bool {
    if secret.is_empty() {
        return false;
    }
    let Some(hex_digest) = signature_header.strip_prefix("sha256=") else {
        return false;
    };
    let Some(expected) = decode_hex(hex_digest) else {
        return false;
    };
    let Ok(mut mac) = HmacSha256::new_from_slice(secret.as_bytes()) else {
        return false;
    };
    mac.update(body);
    mac.verify_slice(&expected).is_ok()
}

async fn outcome(
    secret: &str,
    headers: &HeaderMap,
    body: &Bytes,
    ports: &dyn GithubWebhookPorts,
) -> WebhookOutcome {
    if body.len() > MAX_WEBHOOK_BODY_BYTES {
        return WebhookOutcome::PayloadTooLarge;
    }
    let Some(signature) = headers
        .get("x-hub-signature-256")
        .and_then(|value| value.to_str().ok())
    else {
        return WebhookOutcome::Unauthorized;
    };
    if !verify_signature(secret, body, signature) {
        return WebhookOutcome::Unauthorized;
    }
    let Some(delivery_id) = headers
        .get("x-github-delivery")
        .and_then(|value| value.to_str().ok())
        .filter(|value| !value.is_empty())
    else {
        return WebhookOutcome::BadRequest;
    };
    let Ok(payload) = serde_json::from_slice::<WebhookPayload>(body) else {
        return WebhookOutcome::BadRequest;
    };
    let Some((owner, repo)) = payload.repository.coordinates() else {
        return WebhookOutcome::BadRequest;
    };
    let project = match ports.project_for_repository(&owner, &repo).await {
        Ok(Some(project)) => project,
        Ok(None) => return WebhookOutcome::Accepted,
        Err(_) => return WebhookOutcome::InternalError,
    };
    match ports.record_delivery(&project, delivery_id).await {
        Ok(_) => WebhookOutcome::Accepted,
        Err(_) => WebhookOutcome::InternalError,
    }
}

pub async fn receive(
    secret: &str,
    headers: &HeaderMap,
    body: Bytes,
    ports: &dyn GithubWebhookPorts,
) -> Response {
    outcome(secret, headers, &body, ports).await.into_response()
}

#[cfg(test)]
#[path = "webhook-tests.rs"]
mod tests;
