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
//! default processor ([`ProcessGitLabWebhook`]) reuses the shared
//! [`FactoryEventIngest`] hook and [`dispatch_gitlab_webhook`]; a caller may
//! substitute its own processor, exactly as the original does with
//! `dependencies.process ?? processGitLabWebhook`.
//!
//! Unverified events are dropped before any parsing: GitLab dispatches from the
//! payload, so a body whose signature the platform could not check is never
//! acted on. Ingress failures propagate so the event poller retries the event.

use std::sync::Arc;

use factory_integration_core::Failure;
use factory_integration_core::member_access::GitLabMemberAccess;
use factory_integration_core::session_resolve::SessionController;
use factory_integration_core::subscription_session::{SessionLookup, TenantCredentialPrimer};
use mastra_contracts::gitlab_webhook_metadata::normalize_gitlab_webhook_metadata;
use mastra_contracts::gitlab_webhook_request::{ParsedGitLabWebhook, parse_gitlab_platform_event};
use serde_json::{Map, Value, json};

use crate::subscriptions::{Subscription, SubscriptionStore};
use crate::webhook::{FactoryEventIngest, SUPPORTED_GITLAB_WEBHOOK_EVENTS};
use crate::webhook_classify::GitLabNotification;
use crate::webhook_dispatch::{
    DispatchError, DispatchObserver, NotificationSender, Ports, dispatch_gitlab_webhook,
};
use crate::webhook_signal::kind_wire;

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

/// The Node `console` the default processor writes its webhook diagnostics to.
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

/// The per-delivery options the handler installs for the processor: the source
/// connection identity and the subscription-error journal. The original also
/// passes `onConnectionMismatch` and `onTargetSkipped`, but the Connect handler
/// always installs no-ops for those, so the default processor's observer no-ops
/// them too.
pub struct ProcessOptions<'a> {
    /// `sourceConnectionId`: only subscriptions created under this connection
    /// are delivered.
    pub source_connection_id: &'a str,
    /// The subscription-error journal.
    pub on_target_error: &'a mut dyn TargetErrorJournal,
}

/// The `{status, body}` a processor returns for one delivery.
#[derive(Debug, Clone, PartialEq)]
pub struct ProcessedWebhook {
    pub status: u16,
    pub body: Value,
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
            source_connection_id: event.connection_id,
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
/// Runs the supported-event gate, the factory-event ingestion hook, then session
/// dispatch when a controller is mounted. The GitLab dispatch surfaces and the
/// controller are the host-supplied runtime; `console` carries the original's
/// `console.info` / `console.warn` diagnostics.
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

/// A failure escaping [`ProcessGitLabWebhook::process`]: the ingestion hook
/// rejected, or dispatch threw before or around the loop.
#[derive(Debug, Clone, PartialEq)]
pub enum ProcessError<IError> {
    /// `ingestFactoryEvent` rejected.
    Ingest(IError),
    /// `dispatchGitLabWebhook` threw.
    Dispatch(DispatchError),
}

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
        if !SUPPORTED_GITLAB_WEBHOOK_EVENTS.contains(&parsed.event.as_str()) {
            return Ok(ProcessedWebhook {
                status: 202,
                body: json!({ "ok": true, "ignored": true }),
            });
        }
        let metadata = normalize_gitlab_webhook_metadata(&parsed_metadata(parsed));
        self.console.info(
            "[GitLab Webhook]",
            vec![metadata, json!({ "deliveryId": parsed.delivery_id })],
        );
        if let Some(ingest) = self.ingest.as_mut() {
            ingest.ingest(parsed).map_err(ProcessError::Ingest)?;
        }
        let Some(controller) = self.controller else {
            return Ok(ProcessedWebhook {
                status: 202,
                body: json!({ "ok": true }),
            });
        };
        let source_connection_id = options.source_connection_id;
        let ports = Ports {
            store: self.store,
            member_access: Arc::clone(&self.member_access),
            sessions: self.sessions,
            primer: self.primer,
            controller,
        };
        let outcome = {
            let observer = DeliveryObserver {
                console: &mut *self.console,
                journal: &mut *options.on_target_error,
                delivery_id: parsed.delivery_id.as_str(),
            };
            dispatch_gitlab_webhook(parsed, Some(&ports), Some(source_connection_id), &observer)
                .map_err(ProcessError::Dispatch)?
        };
        if outcome.failed > 0 {
            self.console.warn(&format!(
                "[GitLab Webhook] {} subscribed target(s) failed for delivery {}.",
                outcome.failed, parsed.delivery_id
            ));
        }
        if !outcome.ignored {
            self.console.info(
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

/// The default processor's `DispatchObserver`. The Connect handler installs
/// no-op connection-mismatch and target-skipped callbacks, so those are no-ops
/// here; a subscription error journals through the handler's journal, and the
/// sender drop and session-resolver warnings go to the console.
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
