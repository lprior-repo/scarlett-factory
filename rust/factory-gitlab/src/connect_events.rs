//! Platform Connect ingress for GitLab webhooks: `handleGitLabConnectEvent`.
//!
//! Pinned source: `@mastra/factory/dist/integrations/platform/gitlab/connect-events.js`
//! (the `handleGitLabConnectEvent` export) plus the default processor it falls
//! back to, `processGitLabWebhook` in
//! `dist/integrations/gitlab/webhook.js`. See `rust/MAP.md`.
//!
//! One Connect-forwarded delivery is fed through the same ingress the direct
//! `/web/gitlab/webhook` route uses: the body is parsed with the shared
//! [`parse_gitlab_platform_event`], then a single parsed-processor seam
//! ([`GitLabWebhookProcessor`]) runs rules ingestion and session dispatch. The
//! default processor ([`ProcessGitLabWebhook`]) delegates to the shared
//! [`process_gitlab_webhook`] composition in [`crate::webhook`], the very
//! composition the direct route runs; a caller may substitute its own
//! processor, exactly as the original does with
//! `dependencies.process ?? processGitLabWebhook`.
//!
//! Unverified events are dropped before any parsing: GitLab dispatches from the
//! payload, so a body whose signature the platform could not check is never
//! acted on. Ingress failures propagate so the event poller retries the event.

use factory_integration_core::Failure;
use factory_integration_core::session_resolve::SessionController;
use mastra_contracts::gitlab_webhook_request::{ParsedGitLabWebhook, parse_gitlab_platform_event};
use serde_json::{Value, json};

use crate::subscriptions::{Subscription, SubscriptionStore};
use crate::webhook::{
    FactoryEventIngest, ProcessError, ProcessGitLabWebhook, ProcessOptions, ProcessedWebhook,
    TargetErrorJournal, process_gitlab_webhook,
};
use crate::webhook_dispatch::NotificationSender;

/// The delivery-id prefix every Platform Connect delivery carries.
pub const DELIVERY_ID_PREFIX: &str = "platform";

/// `platform:<connectionId>:<dedupeKey>` — the deterministic delivery id the
/// original builds before it inspects the event.
pub fn platform_delivery_id(connection_id: &str, dedupe_key: &str) -> String {
    format!("{DELIVERY_ID_PREFIX}:{connection_id}:{dedupe_key}")
}

/// One Connect-forwarded GitLab delivery, projected to the fields the handler
/// reads from a `PlatformConnectEventDelivery`.
#[derive(Debug, Clone)]
pub struct ConnectEventDelivery<'a> {
    /// The connection the event arrived on; also the dispatch source identity.
    pub connection_id: &'a str,
    /// `sourceEventId ?? id`: the provider's delivery id when known.
    pub dedupe_key: &'a str,
    /// True when the platform could not verify the provider's signature.
    pub unverified: bool,
    /// The event id, reported when an unverified event is dropped.
    pub id: &'a str,
    /// The provider event type, reported when an unverified event is dropped.
    pub event_type: &'a str,
    /// The raw provider body, parsed from JSON.
    pub payload: Value,
}

/// `logPlatformInfo` / `logPlatformWarn`: the platform logger the handler
/// writes drop, non-acceptance and subscription-failure notices through.
pub trait PlatformLog {
    fn info(&self, message: &str, fields: Value);
    fn warn(&self, message: &str, fields: Value);
}

/// `writePlatformLog`: `[Mastra Factory] LEVEL message {json}\n` on stderr.
/// Shared by the production logger and the replay recorder so both render the
/// same bytes as the original.
pub fn write_platform_log(level: &str, message: &str, fields: &Value) -> String {
    format!(
        "[Mastra Factory] {} {} {}\n",
        level.to_uppercase(),
        message,
        fields
    )
}

/// The single parsed-processor seam: `dependencies.process ?? processGitLabWebhook`.
///
/// The processor receives the already-parsed delivery and the per-delivery
/// options, and returns the `{status, body}` the handler inspects. A non-`202`
/// status is logged; a processor error propagates so the poller retries.
pub trait GitLabWebhookProcessor {
    type Error;

    fn process(
        &mut self,
        parsed: &ParsedGitLabWebhook,
        options: &mut ProcessOptions<'_>,
    ) -> Result<ProcessedWebhook, Self::Error>;
}

/// The dependencies [`handle_gitlab_connect_event`] reads.
///
/// The original also carries `ingestFactoryEvent`, `controller` and `gitlab`;
/// in this port those stable dependencies live in the processor
/// ([`ProcessGitLabWebhook`]) the host supplies, so the handler only needs the
/// processor, the platform logger and the unverified-drop counter.
pub struct ConnectEventDependencies<'a, P> {
    /// The parsed-processor seam; the host supplies
    /// [`ProcessGitLabWebhook`] as the default.
    pub processor: &'a mut P,
    /// The platform logger.
    pub log: &'a mut dyn PlatformLog,
    /// `onUnverifiedDropped`: called for every unverified event dropped.
    pub on_unverified_dropped: Option<&'a mut dyn FnMut()>,
}

/// Feeds one Connect-forwarded GitLab webhook through the same ingress the
/// direct route uses.
///
/// Unverified events are counted, warned and dropped before any parsing, and
/// are never forwarded. A body that is not a webhook object, or whose `object_kind`
/// Factory does not handle, is acknowledged and dropped silently. Otherwise the
/// delivery is parsed and handed to the processor seam with the source
/// connection identity; a non-`202` result is logged, and a processor error
/// propagates so the event poller retries.
pub fn handle_gitlab_connect_event<P>(
    event: &ConnectEventDelivery<'_>,
    dependencies: &mut ConnectEventDependencies<'_, P>,
) -> Result<(), P::Error>
where
    P: GitLabWebhookProcessor,
{
    let delivery_id = platform_delivery_id(event.connection_id, event.dedupe_key);
    if event.unverified {
        if let Some(counter) = dependencies.on_unverified_dropped.as_mut() {
            counter();
        }
        dependencies.log.warn(
            "Platform GitLab event dropped: the platform could not verify its signature",
            json!({
                "connectionId": event.connection_id,
                "eventId": event.id,
                "eventType": event.event_type,
            }),
        );
        return Ok(());
    }
    let Some(parsed) = parse_gitlab_platform_event(event.payload.clone(), &delivery_id) else {
        return Ok(());
    };
    let result = {
        let mut journal = DeliveryFailureJournal {
            delivery_id: delivery_id.as_str(),
            log: &mut *dependencies.log,
        };
        let mut options = ProcessOptions {
            source_connection_id: Some(event.connection_id),
            on_target_error: &mut journal,
        };
        dependencies.processor.process(&parsed, &mut options)?
    };
    if result.status != 202 {
        dependencies.log.info(
            "Platform GitLab event was not accepted by the webhook processor",
            json!({
                "connectionId": event.connection_id,
                "deliveryId": delivery_id,
                "status": result.status,
            }),
        );
    }
    Ok(())
}

/// The handler's `onTargetError`: a subscription failure for the delivery being
/// processed, journaled through the platform logger.
struct DeliveryFailureJournal<'a> {
    delivery_id: &'a str,
    log: &'a mut dyn PlatformLog,
}

impl TargetErrorJournal for DeliveryFailureJournal<'_> {
    fn journal(&self, subscription: &Subscription, error: &Failure) {
        self.log.warn(
            "Platform GitLab event delivery failed for a subscription",
            json!({
                "deliveryId": self.delivery_id,
                "subscriptionId": subscription.id,
                "threadId": subscription.fields.thread_id,
                "error": error.0,
            }),
        );
    }
}

/// The default processor: `processGitLabWebhook`.
///
/// A thin adapter over the shared [`process_gitlab_webhook`] composition the
/// direct route runs, so the Connect handler and the direct route share one
/// orchestration. The GitLab dispatch surfaces and the controller are the
/// host-supplied runtime; `console` carries the original's `console.info` /
/// `console.warn` diagnostics.
impl<S, C, I> GitLabWebhookProcessor for ProcessGitLabWebhook<'_, S, C, I>
where
    S: SubscriptionStore<Error = Failure>,
    C: SessionController,
    C::Session: NotificationSender,
    I: FactoryEventIngest,
{
    type Error = ProcessError<I::Error>;

    fn process(
        &mut self,
        parsed: &ParsedGitLabWebhook,
        options: &mut ProcessOptions<'_>,
    ) -> Result<ProcessedWebhook, ProcessError<I::Error>> {
        process_gitlab_webhook(self, parsed, options)
    }
}
