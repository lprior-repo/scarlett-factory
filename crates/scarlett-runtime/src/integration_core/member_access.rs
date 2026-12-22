use std::sync::Arc;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use crate::integration_core::Failure;

pub const PERMISSION_CHECK_TIMEOUT: Duration = Duration::from_secs(5);

pub const TRUSTED_MEMBER_LEVEL: i64 = 30;

pub const AUTHOR_GATED_KINDS: [&str; 4] = [
    "issue-comment-created",
    "review-comment-created",
    "review-approved",
    "review-dismissed",
];

pub trait GitLabMemberAccess: Send + Sync {
    fn resolve_active_connection_for_host(
        &self,
        installation_external_id: &str,
        _host: &str,
    ) -> Result<String, Failure> {
        Ok(installation_external_id.to_owned())
    }

    fn member_access_level(
        &self,
        connection_id: &str,
        project_id: &str,
        username: &str,
    ) -> Result<Option<i64>, Failure>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GitLabSubscription<'a> {
    pub installation_external_id: &'a str,
    pub host: &'a str,
    pub project_id: &'a str,
}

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
