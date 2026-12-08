//! Port of the GitLab sender gate in `integrations/gitlab/webhook-dispatch.ts`
//! (`isTrustedGitLabSender`).
//!
//! Author-driven notifications only dispatch when the sender is a project
//! member at Maintainer (access level 30) or above. The lookup runs through the
//! subscription's own connection. An unreachable, rejected or slow provider
//! fails closed.

use std::sync::Arc;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use crate::Failure;

/// How long the member lookup may take before the gate fails closed.
pub const PERMISSION_CHECK_TIMEOUT: Duration = Duration::from_secs(5);

/// The lowest project access level (Maintainer) that counts as trusted.
pub const TRUSTED_MEMBER_LEVEL: i64 = 30;

/// Notification kinds whose sender must be a trusted member. Other kinds
/// dispatch without a lookup.
pub const AUTHOR_GATED_KINDS: [&str; 4] = [
    "issue-comment-created",
    "review-comment-created",
    "review-approved",
    "review-dismissed",
];

/// The GitLab operations the gate needs.
pub trait GitLabMemberAccess: Send + Sync {
    /// The connection to query for `host`. The default is the installation id
    /// itself, which is what the JS does when a client has no resolver.
    fn resolve_active_connection_for_host(
        &self,
        installation_external_id: &str,
        _host: &str,
    ) -> Result<String, Failure> {
        Ok(installation_external_id.to_owned())
    }

    /// The access level `username` holds on `project_id`, or `None` when they
    /// are not a member.
    fn member_access_level(
        &self,
        connection_id: &str,
        project_id: &str,
        username: &str,
    ) -> Result<Option<i64>, Failure>;
}

/// The subscription a notification arrived on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GitLabSubscription<'a> {
    pub installation_external_id: &'a str,
    pub host: &'a str,
    pub project_id: &'a str,
}

/// Whether a notification of `kind` from `sender` may dispatch on
/// `subscription`.
///
/// Ungated kinds pass without a lookup. A gated kind with no sender, or with no
/// GitLab client, is refused. Otherwise the sender must hold at least
/// [`TRUSTED_MEMBER_LEVEL`] within [`PERMISSION_CHECK_TIMEOUT`].
pub fn is_trusted_gitlab_sender(
    gitlab: Option<&Arc<dyn GitLabMemberAccess>>,
    kind: &str,
    sender: Option<&str>,
    subscription: &GitLabSubscription<'_>,
) -> bool {
    if !AUTHOR_GATED_KINDS.contains(&kind) {
        return true;
    }
    let (Some(gitlab), Some(sender)) = (gitlab, sender.filter(|sender| !sender.is_empty())) else {
        return false;
    };
    let Ok(connection) = gitlab.resolve_active_connection_for_host(
        subscription.installation_external_id,
        subscription.host,
    ) else {
        return false;
    };

    // The lookup runs on a detached thread so a slow provider can be abandoned
    // at the timeout, the way the JS race abandons its pending promise.
    let (sender_channel, answer) = mpsc::channel();
    let worker = Arc::clone(gitlab);
    let project_id = subscription.project_id.to_owned();
    let username = sender.to_owned();
    thread::spawn(move || {
        let _ =
            sender_channel.send(worker.member_access_level(&connection, &project_id, &username));
    });
    matches!(
        answer.recv_timeout(PERMISSION_CHECK_TIMEOUT),
        Ok(Ok(Some(level))) if level >= TRUSTED_MEMBER_LEVEL
    )
}
