use serde_json::{Value, json};

use crate::gitlab::subscriptions::{GitLabId, Subscription, merge_request_url};
use crate::gitlab::webhook_classify::{
    GitLabNotification, NotificationKind, js_number_value, js_text,
};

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

pub fn build_signal(
    notification: &GitLabNotification,
    delivery_id: &str,
    subscription: &Subscription,
) -> Value {
    let meta = &notification.metadata;
    let session_id = match subscription.fields.session_id.as_deref() {
        Some(session_id) => session_id,
        None => "null",
    };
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
