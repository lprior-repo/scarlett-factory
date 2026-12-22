use std::cell::OnceCell;
use std::sync::Arc;

use crate::integration_core::Failure;
use crate::integration_core::member_access::{
    AUTHOR_GATED_KINDS, GitLabMemberAccess, GitLabSubscription, is_trusted_gitlab_sender,
};
use crate::integration_core::session_resolve::{
    SessionController, SubscriptionBinding, resolve_subscription_session,
};
use crate::integration_core::subscription_session::{
    RequestUser, SessionLookup, SubscriptionRef, TenantCredentialPrimer, subscription_run_context,
};
use scarlett_core::contracts::gitlab_webhook_request::ParsedGitLabWebhook;
use serde_json::Value;

use crate::gitlab::subscriptions::{
    GitLabId, MergeRequestRef, Subscription, SubscriptionStore,
    list_merge_request_subscriptions_for_webhook, retire_merge_request_subscription,
};
use crate::gitlab::webhook_classify::{
    GitLabNotification, NotificationKind, classify_gitlab_webhook, js_text,
};
use crate::gitlab::webhook_signal::{build_signal, kind_wire};

pub trait NotificationSender {
    fn send_notification_signal(&self, signal: &Value, user: &RequestUser) -> Result<(), Failure>;
}

pub trait DispatchObserver {
    fn connection_mismatch(&self, subscription: &Subscription);
    fn target_skipped(&self, subscription: &Subscription);
    fn target_error(&self, subscription: &Subscription, error: &Failure);
    fn sender_rejected(&self, notification: &GitLabNotification);
    fn warn(&self, message: &str);
}

pub struct Ports<'a, S, C> {
    pub store: &'a S,
    pub member_access: Arc<dyn GitLabMemberAccess>,
    pub sessions: &'a dyn SessionLookup,
    pub primer: &'a dyn TenantCredentialPrimer,
    pub controller: &'a C,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    pub delivered: usize,
    pub failed: usize,
    pub skipped: usize,
    pub ignored: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchError {
    GitLabRequired,
    Listing(Failure),
}

enum Step {
    Delivered,
    Skipped,
    Rejected,
}

pub fn dispatch_gitlab_webhook<S, C>(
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
            .map_err(DispatchError::Listing)?;

    let (outcome, rejected) = deliver_all(
        ports,
        observer,
        &notification,
        &parsed.delivery_id,
        source_connection_id,
        &subscriptions,
    );
    if rejected {
        observer.sender_rejected(&notification);
    }
    Ok(outcome)
}

fn deliver_all<S, C>(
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
        match deliver_one(ports, observer, notification, delivery_id, subscription) {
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

fn deliver_one<S, C>(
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
    if !sender_authorized(ports, notification, subscription) {
        return Ok(Step::Rejected);
    }
    let cached: OnceCell<Result<Option<RequestUser>, Failure>> = OnceCell::new();
    let run_context = || {
        cached
            .get_or_init(|| run_context_for(ports, subscription))
            .clone()
    };
    let fields = &subscription.fields;
    let binding = SubscriptionBinding {
        id: &subscription.id,
        session_id: fields.session_id.as_deref(),
        resource_id: Some(fields.resource_id.as_str()),
        thread_id: Some(fields.thread_id.as_str()),
    };
    let Some(session) = resolve_subscription_session(
        ports.controller,
        &binding,
        "GitLab",
        Some(ports.sessions),
        &run_context,
        &|message: &str| observer.warn(message),
    )?
    else {
        return Ok(Step::Skipped);
    };
    let user = run_context()?.ok_or_else(|| {
        Failure(format!(
            "GitLab subscription {} has no resolvable tenant identity; not delivered.",
            subscription.id
        ))
    })?;
    session.send_notification_signal(
        &build_signal(notification, delivery_id, subscription),
        &user,
    )?;
    if let Some(status) = status_after_delivery(notification.kind) {
        retire_merge_request_subscription(&subscription.id, status, ports.store)?;
    }
    Ok(Step::Delivered)
}

pub fn status_after_delivery(kind: NotificationKind) -> Option<&'static str> {
    match kind {
        NotificationKind::PullRequestMerged => Some("merged"),
        NotificationKind::PullRequestClosed => Some("closed"),
        NotificationKind::PullRequestReopened => Some("open"),
        _ => None,
    }
}

pub fn requires_member(kind: NotificationKind) -> bool {
    AUTHOR_GATED_KINDS.contains(&kind_wire(kind))
}

fn run_context_for<S, C>(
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
        .map_err(|error| Failure(error.to_string()))
}

fn sender_authorized<S, C>(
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
}

#[cfg(test)]
mod tests {
    use super::{NotificationKind::*, requires_member, status_after_delivery};

    #[test]
    fn only_terminal_and_reopened_deliveries_change_subscription_status() {
        assert_eq!(status_after_delivery(PullRequestMerged), Some("merged"));
        assert_eq!(status_after_delivery(PullRequestClosed), Some("closed"));
        assert_eq!(status_after_delivery(PullRequestReopened), Some("open"));
        assert_eq!(status_after_delivery(PullRequestEdited), None);
    }

    #[test]
    fn membership_policy_matches_shared_gated_kinds() {
        for kind in [
            IssueCommentCreated,
            ReviewCommentCreated,
            ReviewApproved,
            ReviewDismissed,
        ] {
            assert!(requires_member(kind));
        }
        assert!(!requires_member(PullRequestEdited));
    }
}
