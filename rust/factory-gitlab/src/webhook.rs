//! Shared GitLab webhook processing: the direct route's authentication, the
//! supported-event gate, factory-event ingestion, and session dispatch.
//!
//! Pinned source: `@mastra/factory/dist/integrations/gitlab/webhook.js`,
//! `processGitLabWebhook` (155–191) and `handleGitLabWebhook` (192–197).
//!
//! [`process_gitlab_webhook`] is the single composition both entry points run.
//! The direct route ([`handle_gitlab_webhook`]) adds its own webhook-secret and
//! token authentication in front of it and scopes no connection; the Platform
//! Connect handler (`crate::connect_events::handle_gitlab_connect_event`) runs
//! it through the default [`ProcessGitLabWebhook`] processor, which scopes the
//! delivery to its source connection. Neither entry point re-implements the
//! orchestration, and neither skips the supported-event gate.
//!
//! The composition gates on [`SUPPORTED_GITLAB_WEBHOOK_EVENTS`], logs the
//! normalized delivery metadata, awaits the [`FactoryEventIngest`] hook (its
//! rejection propagates so the delivery is retried), then dispatches sessions
//! through [`dispatch_gitlab_webhook`] when a controller is mounted. A failing
//! ingest therefore prevents dispatch, exactly as the original's sequential
//! `await`s do.

use std::sync::Arc;

use factory_integration_core::Failure;
use factory_integration_core::member_access::GitLabMemberAccess;
use factory_integration_core::session_resolve::SessionController;
use factory_integration_core::subscription_session::{SessionLookup, TenantCredentialPrimer};
use mastra_contracts::gitlab_webhook_metadata::normalize_gitlab_webhook_metadata;
use mastra_contracts::gitlab_webhook_request::{
    GitLabWebhookHeaders, GitLabWebhookRequestError, ParsedGitLabWebhook, parse_gitlab_webhook,
};
use serde_json::{Map, Value, json};

use crate::subscriptions::{Subscription, SubscriptionStore};
use crate::webhook_classify::GitLabNotification;
use crate::webhook_dispatch::{
    DispatchError, DispatchObserver, NotificationSender, Ports, dispatch_gitlab_webhook,
};
use crate::webhook_signal::kind_wire;

/// Event names the direct route ingests (`SUPPORTED_GITLAB_WEBHOOK_EVENTS`).
pub const SUPPORTED_GITLAB_WEBHOOK_EVENTS: [&str; 4] =
    ["Issue Hook", "Note Hook", "Merge Request Hook", "Push Hook"];

/// Narrow port for the factory-event ingestion hook (`ingestFactoryEvent`).
///
/// The original awaits a Promise; this port is synchronous, and its error type
/// is the caller's. A failing ingest propagates unchanged from
/// [`process_gitlab_webhook`] and prevents dispatch. The hook is optional: the
/// original calls it only when `ingestFactoryEvent` is configured.
pub trait FactoryEventIngest {
    type Error;

    fn ingest(&mut self, delivery: &ParsedGitLabWebhook) -> Result<(), Self::Error>;
}

/// The Node `console` the composition writes its webhook diagnostics to.
pub trait WebhookConsole {
    /// `console.info(message, ...rest)`.
    fn info(&self, message: &str, rest: Vec<Value>);
    /// `console.warn(message)`.
    fn warn(&self, message: &str);
}

/// `onTargetError(subscription, error)`: one subscription failed for a delivery.
pub trait TargetErrorJournal {
    fn journal(&self, subscription: &Subscription, error: &Failure);
}

/// The per-delivery options the composition reads beside the parsed delivery.
///
/// `sourceConnectionId` scopes dispatch to the subscriptions created under one
/// connection; the direct route leaves it `None`, so every listed subscription
/// is eligible, while the Connect handler sets it to the event's connection.
/// The original also passes `onConnectionMismatch` and `onTargetSkipped`, but
/// both entry points install no-ops for those, so [`DeliveryObserver`] no-ops
/// them too.
pub struct ProcessOptions<'a> {
    /// `sourceConnectionId`: only subscriptions created under this connection
    /// are delivered.
    pub source_connection_id: Option<&'a str>,
    /// The subscription-error journal.
    pub on_target_error: &'a mut dyn TargetErrorJournal,
}

/// The `{status, body}` a processed delivery yields.
#[derive(Debug, Clone, PartialEq)]
pub struct ProcessedWebhook {
    pub status: u16,
    pub body: Value,
}

/// A failure escaping [`process_gitlab_webhook`]: the ingestion hook rejected,
/// or dispatch threw before or around the loop.
#[derive(Debug, Clone, PartialEq)]
pub enum ProcessError<IError> {
    /// `ingestFactoryEvent` rejected.
    Ingest(IError),
    /// `dispatchGitLabWebhook` threw.
    Dispatch(DispatchError),
}

/// The host-supplied runtime the composition reads: the ingestion hook, the
/// controller, the GitLab dispatch surfaces and the diagnostics console.
///
/// The direct route and the Connect handler both build one of these and feed it
/// to [`process_gitlab_webhook`]; a `None` controller skips dispatch, exactly
/// as the original's `!options.controller` early return does.
pub struct ProcessGitLabWebhook<'a, S, C, I> {
    /// `options.ingestFactoryEvent`.
    pub ingest: Option<&'a mut I>,
    /// `options.controller`; absent means dispatch is skipped.
    pub controller: Option<&'a C>,
    /// The subscription store (`gitlab.integrationStorage`).
    pub store: &'a S,
    /// The sender gate (`gitlab.getProjectMemberAccessLevel`).
    pub member_access: Arc<dyn GitLabMemberAccess>,
    /// The Factory session rows (`gitlab.sourceControlStorage`).
    pub sessions: &'a dyn SessionLookup,
    /// Tenant credential priming for a subscription's run.
    pub primer: &'a dyn TenantCredentialPrimer,
    /// The webhook diagnostics console.
    pub console: &'a mut dyn WebhookConsole,
}

/// `processGitLabWebhook` (webhook.js 155–191): the shared processing
/// composition.
///
/// Runs the supported-event gate, logs the normalized delivery metadata, awaits
/// the factory-event ingestion hook (its rejection propagates, so the delivery
/// is retried and dispatch never runs), then dispatches sessions through
/// [`dispatch_gitlab_webhook`] when a controller is mounted. A delivery whose
/// subscriptions all failed warns; a non-ignored dispatch logs the session
/// delivery tally. Returns the `{status, body}` both entry points surface.
pub fn process_gitlab_webhook<S, C, I>(
    webhook: &mut ProcessGitLabWebhook<'_, S, C, I>,
    parsed: &ParsedGitLabWebhook,
    options: &mut ProcessOptions<'_>,
) -> Result<ProcessedWebhook, ProcessError<I::Error>>
where
    S: SubscriptionStore<Error = Failure>,
    C: SessionController,
    C::Session: NotificationSender,
    I: FactoryEventIngest,
{
    if !SUPPORTED_GITLAB_WEBHOOK_EVENTS.contains(&parsed.event.as_str()) {
        return Ok(ProcessedWebhook {
            status: 202,
            body: json!({ "ok": true, "ignored": true }),
        });
    }
    let metadata = normalize_gitlab_webhook_metadata(&parsed_metadata(parsed));
    webhook.console.info(
        "[GitLab Webhook]",
        vec![metadata, json!({ "deliveryId": parsed.delivery_id })],
    );
    if let Some(ingest) = webhook.ingest.as_mut() {
        ingest.ingest(parsed).map_err(ProcessError::Ingest)?;
    }
    let Some(controller) = webhook.controller else {
        return Ok(ProcessedWebhook {
            status: 202,
            body: json!({ "ok": true }),
        });
    };
    let source_connection_id = options.source_connection_id;
    let ports = Ports {
        store: webhook.store,
        member_access: Arc::clone(&webhook.member_access),
        sessions: webhook.sessions,
        primer: webhook.primer,
        controller,
    };
    let outcome = {
        let observer = DeliveryObserver {
            console: &mut *webhook.console,
            journal: &mut *options.on_target_error,
            delivery_id: parsed.delivery_id.as_str(),
        };
        dispatch_gitlab_webhook(parsed, Some(&ports), source_connection_id, &observer)
            .map_err(ProcessError::Dispatch)?
    };
    if outcome.failed > 0 {
        webhook.console.warn(&format!(
            "[GitLab Webhook] {} subscribed target(s) failed for delivery {}.",
            outcome.failed, parsed.delivery_id
        ));
    }
    if !outcome.ignored {
        webhook.console.info(
            "[GitLab Webhook] session delivery",
            vec![json!({
                "deliveryId": parsed.delivery_id,
                "delivered": outcome.delivered,
                "failed": outcome.failed,
                "skipped": outcome.skipped,
                "ignored": outcome.ignored,
            })],
        );
    }
    Ok(ProcessedWebhook {
        status: 202,
        body: json!({ "ok": true }),
    })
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
    /// Maps a [`ProcessedWebhook`] to its HTTP outcome. `process_gitlab_webhook`
    /// only ever accepts (202); `ignored` marks the unsupported-event body.
    fn from_processed(processed: &ProcessedWebhook) -> Self {
        let ignored = processed
            .body
            .get("ignored")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Self::Accepted { ignored }
    }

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

/// `handleGitLabWebhook` (webhook.js 192–197): authenticates a raw direct
/// webhook request, then runs the shared [`process_gitlab_webhook`] composition.
///
/// Refusals short-circuit before any processing. The direct route scopes no
/// connection, so `source_connection_id` is `None`; the subscription-error
/// journal is the caller's (the route's `onTargetError`). The controller and
/// the GitLab dispatch surfaces ride in `webhook`; a `None` controller skips
/// dispatch, exactly as the original's `...options.controller && gitlab`
/// spread does.
pub fn handle_gitlab_webhook<S, C, I>(
    secret: &str,
    headers: GitLabWebhookHeaders<'_>,
    raw_body: &[u8],
    webhook: &mut ProcessGitLabWebhook<'_, S, C, I>,
    on_target_error: &mut dyn TargetErrorJournal,
) -> Result<WebhookOutcome, ProcessError<I::Error>>
where
    S: SubscriptionStore<Error = Failure>,
    C: SessionController,
    C::Session: NotificationSender,
    I: FactoryEventIngest,
{
    let parsed = match parse_gitlab_webhook(secret, headers, raw_body) {
        Ok(parsed) => parsed,
        Err(error) => return Ok(WebhookOutcome::Refused(error)),
    };
    let mut options = ProcessOptions {
        source_connection_id: None,
        on_target_error,
    };
    let processed = process_gitlab_webhook(webhook, &parsed, &mut options)?;
    Ok(WebhookOutcome::from_processed(&processed))
}

/// The parsed delivery as a JSON value, for
/// [`normalize_gitlab_webhook_metadata`], which reads `event` and `payload`.
fn parsed_metadata(parsed: &ParsedGitLabWebhook) -> Value {
    json!({
        "event": parsed.event,
        "deliveryId": parsed.delivery_id,
        "payload": parsed.payload,
    })
}

/// The composition's `DispatchObserver`. Both entry points install no-op
/// connection-mismatch and target-skipped callbacks, so those are no-ops here;
/// a subscription error journals through the caller's journal, and the sender
/// drop goes to the console.
struct DeliveryObserver<'a> {
    console: &'a mut dyn WebhookConsole,
    journal: &'a mut dyn TargetErrorJournal,
    delivery_id: &'a str,
}

impl DispatchObserver for DeliveryObserver<'_> {
    fn connection_mismatch(&self, _subscription: &Subscription) {}

    fn target_skipped(&self, _subscription: &Subscription) {}

    fn target_error(&self, subscription: &Subscription, error: &Failure) {
        self.journal.journal(subscription, error);
    }

    fn sender_rejected(&self, notification: &GitLabNotification) {
        let mut fields = Map::new();
        fields.insert("deliveryId".to_owned(), json!(self.delivery_id));
        fields.insert(
            "repository".to_owned(),
            json!(notification.metadata.project_path),
        );
        if let Some(sender) = notification.metadata.sender.as_deref() {
            fields.insert("sender".to_owned(), json!(sender));
        }
        fields.insert("kind".to_owned(), json!(kind_wire(notification.kind)));
        self.console.info(
            "[GitLab Webhook] sender not authorized",
            vec![Value::Object(fields)],
        );
    }

    fn warn(&self, message: &str) {
        self.console.warn(message);
    }
}
