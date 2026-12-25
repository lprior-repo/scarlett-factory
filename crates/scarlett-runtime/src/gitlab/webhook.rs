use std::sync::Arc;

use crate::integration_core::Failure;
use crate::integration_core::member_access::GitLabMemberAccess;
use crate::integration_core::session_resolve::SessionController;
use crate::integration_core::subscription_session::{SessionLookup, TenantCredentialPrimer};
use scarlett_core::contracts::gitlab_webhook_metadata::normalize_gitlab_webhook_metadata;
use scarlett_core::contracts::gitlab_webhook_request::{
    GitLabWebhookRequestError, ParsedGitLabWebhook, };
use serde_json::{Map, Value, json};

use crate::gitlab::subscriptions::{Subscription, SubscriptionStore};
use crate::gitlab::webhook_classify::GitLabNotification;
use crate::gitlab::webhook_dispatch::{
    DispatchError, DispatchObserver, NotificationSender, Ports, dispatch_gitlab_webhook,
};
use crate::gitlab::webhook_signal::kind_wire;

pub const SUPPORTED_GITLAB_WEBHOOK_EVENTS: [&str; 4] =
    ["Issue Hook", "Note Hook", "Merge Request Hook", "Push Hook"];

pub trait FactoryEventIngest {
    type Error;

    fn ingest(&mut self, delivery: &ParsedGitLabWebhook) -> Result<(), Self::Error>;
}

pub trait WebhookConsole {
    fn info(&self, message: &str, rest: Vec<Value>);
    fn warn(&self, message: &str);
}

pub trait TargetErrorJournal {
    fn journal(&self, subscription: &Subscription, error: &Failure);
}

pub struct ProcessOptions<'a> {
    pub source_connection_id: Option<&'a str>,
    pub on_target_error: &'a mut dyn TargetErrorJournal,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProcessedWebhook {
    pub status: u16,
    pub body: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ProcessError<IError> {
    Ingest(IError),
    Dispatch(DispatchError),
}

pub struct ProcessGitLabWebhook<'a, S, C, I> {
    pub ingest: Option<&'a mut I>,
    pub controller: Option<&'a C>,
    pub store: &'a S,
    pub member_access: Arc<dyn GitLabMemberAccess>,
    pub sessions: &'a dyn SessionLookup,
    pub primer: &'a dyn TenantCredentialPrimer,
    pub console: &'a mut dyn WebhookConsole,
}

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebhookOutcome {
    Accepted { ignored: bool },
    Refused(GitLabWebhookRequestError),
}

impl WebhookOutcome {
    pub fn status(&self) -> u16 {
        match self {
            Self::Accepted { .. } => 202,
            Self::Refused(error) => error.status(),
        }
    }

    pub fn body(&self) -> Value {
        match self {
            Self::Accepted { ignored: true } => json!({ "ok": true, "ignored": true }),
            Self::Accepted { ignored: false } => json!({ "ok": true }),
            Self::Refused(error) => json!({ "error": error.code(), "message": error.message() }),
        }
    }
}

fn parsed_metadata(parsed: &ParsedGitLabWebhook) -> Value {
    json!({
        "event": parsed.event,
        "deliveryId": parsed.delivery_id,
        "payload": parsed.payload,
    })
}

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
