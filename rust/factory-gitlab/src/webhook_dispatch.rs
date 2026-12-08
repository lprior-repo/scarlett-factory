//! Port of `dispatchGitLabWebhook` in `integrations/gitlab/webhook-dispatch.js`.
//!
//! Session resolution is `factory_integration_core::session_resolve`; the
//! session controller is a parameter, so the host supplies the real runtime.
//! See `rust/MAP.md`.

use std::sync::Arc;
use std::sync::Mutex;

use factory_integration_core::BoxFuture;
use factory_integration_core::Failure;
use factory_integration_core::member_access::{
    GitLabMemberAccess, GitLabSubscription, is_trusted_gitlab_sender,
};
use factory_integration_core::session_resolve::{
    RunContext, SessionController, SubscriptionBinding, resolve_subscription_session,
};
use factory_integration_core::subscription_session::{
    RequestUser, SessionLookup, SubscriptionRef, TenantCredentialPrimer, subscription_run_context,
};
use mastra_contracts::gitlab_webhook_request::ParsedGitLabWebhook;

use crate::subscriptions::{
    GitLabId, MergeRequestRef, Subscription, SubscriptionStore,
    list_merge_request_subscriptions_for_webhook, retire_merge_request_subscription,
};
use crate::webhook_classify::{
    GitLabNotification, NotificationKind, classify_gitlab_webhook, js_text,
};
use crate::webhook_classify::Priority;
use crate::webhook_signal::{build_signal, kind_wire};
use factory_integration_core::notification_sender::{
    Acceptance, ActiveBehavior, IdleBehavior, NotificationInput, NotificationSender,
    NotificationTarget, Priority as SeamPriority,
};

/// Wall clock for `created_at_ms`; the host supplies the real time.
pub trait Clock: Sync {
    fn now_ms(&self) -> u64;
}

/// Maps the GitLab priority onto the runtime's notification priority.
fn seam_priority(priority: Priority) -> SeamPriority {
    match priority {
        Priority::Urgent => SeamPriority::Urgent,
        Priority::High => SeamPriority::High,
        Priority::Medium => SeamPriority::Medium,
        Priority::Low => SeamPriority::Low,
    }
}

/// The JS `on*` callbacks in `dependencies`, plus the `console.warn` the
/// session resolver writes.
pub trait DispatchObserver: Sync {
    fn connection_mismatch(&self, subscription: &Subscription);
    fn target_skipped(&self, subscription: &Subscription);
    fn target_error(&self, subscription: &Subscription, error: &Failure);
    fn sender_rejected(&self, notification: &GitLabNotification);
    fn warn(&self, message: &str);
}

/// The dependencies `dispatchGitLabWebhook` reads when a GitLab integration is present.
pub struct Ports<'a, S, C> {
    pub store: &'a S,
    pub member_access: Arc<dyn GitLabMemberAccess>,
    pub sessions: &'a dyn SessionLookup,
    pub primer: &'a dyn TenantCredentialPrimer,
    pub controller: &'a C,
    pub clock: &'a dyn Clock,
}

/// The `{delivered, failed, skipped, ignored}` result.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    pub delivered: usize,
    pub failed: usize,
    pub skipped: usize,
    pub ignored: bool,
}

/// Failures that escape the dispatch loop (the JS `throw`s before or around it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchError {
    /// No GitLab integration is configured, so subscriptions cannot be loaded.
    GitLabRequired,
    /// Loading the merge request's subscriptions failed.
    Listing(Failure),
}

enum Step {
    Delivered,
    Skipped,
    Rejected,
}

/// Port of `dispatchGitLabWebhook`.
pub async fn dispatch_gitlab_webhook<S, C>(
    parsed: &ParsedGitLabWebhook,
    ports: Option<&Ports<'_, S, C>>,
    source_connection_id: Option<&str>,
    observer: &dyn DispatchObserver,
) -> Result<Outcome, DispatchError>
where
    S: SubscriptionStore<Error = Failure>,
    C: SessionController,
    C::Session: NotificationSender,
{
    let Some(notification) = classify_gitlab_webhook(parsed) else {
        return Ok(Outcome {
            ignored: true,
            ..Outcome::default()
        });
    };
    let ports = ports.ok_or(DispatchError::GitLabRequired)?;
    let mr = MergeRequestRef {
        host: notification.metadata.host.clone(),
        project_id: GitLabId::Text(js_text(notification.metadata.project_id)),
        change_request_id: GitLabId::Text(js_text(notification.metadata.merge_request_iid)),
    };
    let include_terminal = notification.action == "reopen";
    let subscriptions =
        list_merge_request_subscriptions_for_webhook(&mr, include_terminal, ports.store)
            .await
            .map_err(DispatchError::Listing)?;

    let (outcome, rejected) = deliver_all(
        ports,
        observer,
        &notification,
        &parsed.delivery_id,
        source_connection_id,
        &subscriptions,
    )
    .await;
    if rejected {
        observer.sender_rejected(&notification);
    }
    Ok(outcome)
}

/// Delivers to each listed subscription. Returns the tally and whether a sender was rejected.
async fn deliver_all<S, C>(
    ports: &Ports<'_, S, C>,
    observer: &dyn DispatchObserver,
    notification: &GitLabNotification,
    delivery_id: &str,
    source_connection_id: Option<&str>,
    subscriptions: &[Subscription],
) -> (Outcome, bool)
where
    S: SubscriptionStore<Error = Failure>,
    C: SessionController,
    C::Session: NotificationSender,
{
    let mut outcome = Outcome::default();
    let mut rejected = false;
    for subscription in subscriptions {
        if source_connection_id.is_some_and(|connection| {
            connection != subscription.fields.data.installation_external_id
        }) {
            outcome.skipped += 1;
            observer.connection_mismatch(subscription);
            continue;
        }
        match deliver_one(ports, observer, notification, delivery_id, subscription).await {
            Ok(Step::Delivered) => outcome.delivered += 1,
            Ok(Step::Skipped) => {
                outcome.skipped += 1;
                observer.target_skipped(subscription);
            }
            Ok(Step::Rejected) => rejected = true,
            Err(error) => {
                outcome.failed += 1;
                observer.target_error(subscription, &error);
            }
        }
    }
    (outcome, rejected)
}

/// The per-subscription body of the JS `try` block.
async fn deliver_one<S, C>(
    ports: &Ports<'_, S, C>,
    observer: &dyn DispatchObserver,
    notification: &GitLabNotification,
    delivery_id: &str,
    subscription: &Subscription,
) -> Result<Step, Failure>
where
    S: SubscriptionStore<Error = Failure>,
    C: SessionController,
    C::Session: NotificationSender,
{
    if !sender_authorized(ports, notification, subscription).await {
        return Ok(Step::Rejected);
    }
    let run_context = SubscriptionRunContext::new(ports, subscription);
    let fields = &subscription.fields;
    let binding = SubscriptionBinding {
        id: &subscription.id,
        session_id: fields.session_id.as_deref(),
        resource_id: Some(fields.resource_id.as_str()),
        thread_id: Some(fields.thread_id.as_str()),
    };
    let warn = |message: &str| observer.warn(message);
    let Some(session) = resolve_subscription_session(
        ports.controller,
        &binding,
        "GitLab",
        Some(ports.sessions),
        &run_context,
        &warn,
    )
    .await?
    else {
        return Ok(Step::Skipped);
    };
    let user = run_context.request_user().await?.ok_or_else(|| {
        Failure(format!(
            "GitLab subscription {} has no resolvable tenant identity; not delivered.",
            subscription.id
        ))
    })?;
    let session_id = subscription.fields.session_id.as_deref().ok_or_else(|| {
        Failure(format!(
            "GitLab subscription {} has no session id; not delivered.",
            subscription.id
        ))
    })?;
    let input = NotificationInput {
        id: uuid::Uuid::new_v4().to_string(),
        source: "gitlab".to_owned(),
        kind: kind_wire(notification.kind).to_owned(),
        priority: seam_priority(notification.priority),
        content: notification.summary.clone(),
        metadata: build_signal(notification, delivery_id, subscription),
        created_at_ms: ports.clock.now_ms(),
        dedupe_key: None,
        coalesce_key: None,
        source_id: None,
    };
    let target = NotificationTarget {
        session_id,
        thread_id: &subscription.fields.thread_id,
        resource_id: &subscription.fields.resource_id,
        user: &user,
        scopes: &[],
        require_claimed_owner: false,
        active: ActiveBehavior::Deliver,
        idle: IdleBehavior::Wake,
    };
    match session.send_notification(&input, &target).await? {
        Acceptance::Delivered { .. } | Acceptance::Persisted | Acceptance::Deferred { .. } => {}
        Acceptance::Discarded { reason } | Acceptance::Blocked { reason } => {
            return Err(Failure(reason));
        }
    }
    retire_after_delivery(ports.store, notification, &subscription.id).await?;
    Ok(Step::Delivered)
}

/// Terminal notifications close the subscription; a reopen reopens it.
async fn retire_after_delivery<S: SubscriptionStore<Error = Failure>>(
    store: &S,
    notification: &GitLabNotification,
    subscription_id: &str,
) -> Result<(), Failure> {
    if notification.terminal {
        let status = if notification.kind == NotificationKind::PullRequestMerged {
            "merged"
        } else {
            "closed"
        };
        retire_merge_request_subscription(subscription_id, status, store).await
    } else if notification.action == "reopen" {
        retire_merge_request_subscription(subscription_id, "open", store).await
    } else {
        Ok(())
    }
}

/// `subscriptionRunContext` for one subscription, resolved at most once per
/// delivery (the JS lazy `runContext`). The result is memoised; the lock is
/// never held across an await, and a delivery runs its steps in sequence, so
/// the lookup cannot race itself.
struct SubscriptionRunContext<'r, 'p, S, C> {
    ports: &'r Ports<'p, S, C>,
    subscription: &'r Subscription,
    resolved: Mutex<Option<Result<Option<RequestUser>, Failure>>>,
}

impl<'r, 'p, S, C> SubscriptionRunContext<'r, 'p, S, C> {
    fn new(ports: &'r Ports<'p, S, C>, subscription: &'r Subscription) -> Self {
        Self {
            ports,
            subscription,
            resolved: Mutex::new(None),
        }
    }

    async fn resolve(&self) -> Result<Option<RequestUser>, Failure> {
        if let Some(cached) = self.cached() {
            return cached;
        }
        let computed = run_context_for(self.ports, self.subscription).await;
        self.store(computed.clone());
        computed
    }

    fn cached(&self) -> Option<Result<Option<RequestUser>, Failure>> {
        self.resolved.lock().ok().and_then(|slot| slot.clone())
    }

    fn store(&self, value: Result<Option<RequestUser>, Failure>) {
        if let Ok(mut slot) = self.resolved.lock() {
            slot.get_or_insert(value);
        }
    }
}

impl<S: Sync, C: Sync> RunContext for SubscriptionRunContext<'_, '_, S, C> {
    fn request_user(&self) -> BoxFuture<'_, Option<RequestUser>> {
        Box::pin(SubscriptionRunContext::resolve(self))
    }
}

async fn run_context_for<S, C>(
    ports: &Ports<'_, S, C>,
    subscription: &Subscription,
) -> Result<Option<RequestUser>, Failure> {
    let fields = &subscription.fields;
    let subscription_ref = SubscriptionRef {
        id: &subscription.id,
        org_id: Some(&fields.org_id),
        session_id: fields.session_id.as_deref(),
        subscribed_by_user_id: fields.data.subscribed_by_user_id.as_deref(),
    };
    subscription_run_context(&subscription_ref, Some(ports.sessions), ports.primer)
        .await
        .map_err(|error| Failure(error.to_string()))
}

/// `isTrustedGitLabSender`. The stored project id is passed to the lookup as
/// its text, as the JS passes `subscription.data.projectId`.
async fn sender_authorized<S, C>(
    ports: &Ports<'_, S, C>,
    notification: &GitLabNotification,
    subscription: &Subscription,
) -> bool {
    let data = &subscription.fields.data;
    let project_id = data.project_id.to_string();
    is_trusted_gitlab_sender(
        Some(&ports.member_access),
        kind_wire(notification.kind),
        notification.metadata.sender.as_deref(),
        &GitLabSubscription {
            installation_external_id: &data.installation_external_id,
            host: &data.host,
            project_id: &project_id,
        },
    )
    .await
}
