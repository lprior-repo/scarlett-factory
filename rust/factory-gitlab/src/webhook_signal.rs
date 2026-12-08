//! Signal and target-URL construction from `integrations/gitlab/webhook-dispatch.js`:
//! `notificationTargetUrl` and the `sendNotificationSignal` payload the dispatch
//! loop hands to a session.

use serde_json::{Value, json};

use crate::subscriptions::{GitLabId, Subscription, merge_request_url};
use crate::webhook_classify::{GitLabNotification, NotificationKind, js_number_value, js_text};

/// The kebab-case wire name of a notification kind (`notification.kind`).
pub fn kind_wire(kind: NotificationKind) -> &'static str {
    match kind {
        NotificationKind::ReviewApproved => "review-approved",
        NotificationKind::ReviewDismissed => "review-dismissed",
        NotificationKind::PullRequestMerged => "pull-request-merged",
        NotificationKind::PullRequestClosed => "pull-request-closed",
        NotificationKind::PullRequestReopened => "pull-request-reopened",
        NotificationKind::PullRequestSynchronize => "pull-request-synchronize",
        NotificationKind::PullRequestEdited => "pull-request-edited",
        NotificationKind::ReviewCommentCreated => "review-comment-created",
        NotificationKind::IssueCommentCreated => "issue-comment-created",
    }
}

/// `notificationTargetUrl`: the payload's `object_attributes.url` when it is a
/// non-empty string, otherwise the merge request's web URL.
pub fn notification_target_url(notification: &GitLabNotification) -> String {
    let url = notification
        .payload
        .get("object_attributes")
        .and_then(|attributes| attributes.get("url"))
        .and_then(Value::as_str)
        .filter(|url| !url.is_empty());
    match url {
        Some(url) => url.to_owned(),
        None => merge_request_url(
            &notification.metadata.host,
            &notification.metadata.project_path,
            &GitLabId::Text(js_text(notification.metadata.merge_request_iid)),
        ),
    }
}

/// The `sendNotificationSignal` input for one subscription. `dedupeKey` renders
/// a missing session id as the JavaScript `null`.
pub fn build_signal(
    notification: &GitLabNotification,
    delivery_id: &str,
    subscription: &Subscription,
) -> Value {
    let meta = &notification.metadata;
    let session_id = subscription.fields.session_id.as_deref().unwrap_or("null");
    json!({
        "source": "gitlab",
        "kind": kind_wire(notification.kind),
        "summary": notification.summary,
        "priority": notification.priority,
        "payload": notification.payload.clone(),
        "sourceId": delivery_id,
        "dedupeKey": format!("{delivery_id}:{session_id}:{}", subscription.fields.thread_id),
        "coalesceKey": format!(
            "gitlab:{}:{}:merge-request:{}",
            meta.host,
            js_text(meta.project_id),
            js_text(meta.merge_request_iid)
        ),
        "metadata": {
            "event": meta.event,
            "action": notification.action,
            "repository": meta.project_path,
            "mergeRequestIid": js_number_value(meta.merge_request_iid),
            "targetUrl": notification_target_url(notification),
            "deliveryId": delivery_id,
        },
    })
}
