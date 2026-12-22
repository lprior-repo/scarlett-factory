use crate::integration_core::Failure;
use crate::integration_core::session_resolve::SessionController;
use scarlett_core::contracts::gitlab_webhook_request::{
    ParsedGitLabWebhook, parse_gitlab_platform_event,
};
use serde_json::{Value, json};

use crate::gitlab::subscriptions::{Subscription, SubscriptionStore};
use crate::gitlab::webhook::{
    FactoryEventIngest, ProcessError, ProcessGitLabWebhook, ProcessOptions, ProcessedWebhook,
    TargetErrorJournal, process_gitlab_webhook,
};
use crate::gitlab::webhook_dispatch::NotificationSender;

pub const DELIVERY_ID_PREFIX: &str = "platform";

pub fn platform_delivery_id(connection_id: &str, dedupe_key: &str) -> String {
    format!("{DELIVERY_ID_PREFIX}:{connection_id}:{dedupe_key}")
}

#[derive(Debug, Clone)]
pub struct ConnectEventDelivery<'a> {
    pub connection_id: &'a str,
    pub dedupe_key: &'a str,
    pub unverified: bool,
    pub id: &'a str,
    pub event_type: &'a str,
    pub payload: Value,
}

pub trait PlatformLog {
    fn info(&self, message: &str, fields: Value);
    fn warn(&self, message: &str, fields: Value);
}

pub fn write_platform_log(level: &str, message: &str, fields: &Value) -> String {
    format!(
        "[Scarlett Factory] {} {} {}\n",
        level.to_uppercase(),
        message,
        fields
    )
}

pub trait GitLabWebhookProcessor {
    type Error;

    fn process(
        &mut self,
        parsed: &ParsedGitLabWebhook,
        options: &mut ProcessOptions<'_>,
    ) -> Result<ProcessedWebhook, Self::Error>;
}

pub struct ConnectEventDependencies<'a, P> {
    pub processor: &'a mut P,
    pub log: &'a mut dyn PlatformLog,
    pub on_unverified_dropped: Option<&'a mut dyn FnMut()>,
}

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
