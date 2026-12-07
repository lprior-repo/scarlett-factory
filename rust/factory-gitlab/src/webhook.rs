//! Direct GitLab webhook ingress: authentication, supported-event gating, and
//! factory-event ingestion.
//!
//! Pinned source: `@mastra/factory/dist/integrations/gitlab/webhook.js`,
//! `processGitLabWebhook` (155–191) and `handleGitLabWebhook` (192–197).
//!
//! Not ported here: the controller branch of `processGitLabWebhook`, which
//! calls `dispatchGitLabWebhook`. That is the open dispatch dependency in
//! `rust/MAP.md`.

use mastra_contracts::gitlab_webhook_request::{
    GitLabWebhookHeaders, GitLabWebhookRequestError, ParsedGitLabWebhook, parse_gitlab_webhook,
};
use serde_json::{Value, json};

/// Event names the direct route ingests (`SUPPORTED_GITLAB_WEBHOOK_EVENTS`).
pub const SUPPORTED_GITLAB_WEBHOOK_EVENTS: [&str; 4] =
    ["Issue Hook", "Note Hook", "Merge Request Hook", "Push Hook"];

/// Narrow port for the factory-event ingestion hook (`ingestFactoryEvent`).
///
/// The original awaits a Promise; this port is synchronous, and its error type
/// is the caller's. A failing ingest propagates unchanged from
/// [`handle_gitlab_webhook`]. The hook is optional: the original calls it only
/// when `ingestFactoryEvent` is configured.
pub trait FactoryEventIngest {
    type Error;

    fn ingest(&mut self, delivery: &ParsedGitLabWebhook) -> Result<(), Self::Error>;
}

/// The HTTP-visible result of a webhook delivery that was handled without error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebhookOutcome {
    /// Authenticated delivery; `ignored` marks an unsupported event that was
    /// not ingested.
    Accepted { ignored: bool },
    /// Refused before ingestion, with the pinned status and body.
    Refused(GitLabWebhookRequestError),
}

impl WebhookOutcome {
    /// HTTP status code.
    pub fn status(&self) -> u16 {
        match self {
            Self::Accepted { .. } => 202,
            Self::Refused(error) => error.status(),
        }
    }

    /// JSON response body.
    pub fn body(&self) -> Value {
        match self {
            Self::Accepted { ignored: true } => json!({ "ok": true, "ignored": true }),
            Self::Accepted { ignored: false } => json!({ "ok": true }),
            Self::Refused(error) => json!({ "error": error.code(), "message": error.message() }),
        }
    }
}

/// Authenticates a raw direct webhook request, then ingests supported events.
///
/// Refusals short-circuit before ingestion. Unsupported events return
/// `Accepted { ignored: true }` without calling `ingest`. With no ingester
/// (`ingest` is `None`), supported events are accepted without ingestion, as
/// in the original when `ingestFactoryEvent` is not configured. Ingest failures
/// are returned as `Err`.
pub fn handle_gitlab_webhook<I: FactoryEventIngest>(
    secret: &str,
    headers: GitLabWebhookHeaders<'_>,
    raw_body: &[u8],
    ingest: Option<&mut I>,
) -> Result<WebhookOutcome, I::Error> {
    let delivery = match parse_gitlab_webhook(secret, headers, raw_body) {
        Ok(delivery) => delivery,
        Err(error) => return Ok(WebhookOutcome::Refused(error)),
    };
    if !SUPPORTED_GITLAB_WEBHOOK_EVENTS.contains(&delivery.event.as_str()) {
        return Ok(WebhookOutcome::Accepted { ignored: true });
    }
    if let Some(ingest) = ingest {
        ingest.ingest(&delivery)?;
    }
    Ok(WebhookOutcome::Accepted { ignored: false })
}
