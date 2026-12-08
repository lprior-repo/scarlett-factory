//! Sender authorization for author-gated notification kinds (`isAuthorizedGithubSender`).

use mastra_contracts::github_subscription_keys::resolve_authorized_bots;

use crate::classify::Notification;
use crate::identity::{GithubAppIdentity, is_factory_app_sender};
use crate::js::js_trim;

/// Permission levels that may trigger work through author-gated notifications.
pub const AUTHORIZED_PERMISSIONS: [&str; 3] = ["admin", "maintain", "write"];

/// Notification kinds whose sender must be authorized.
pub const AUTHOR_GATED_KINDS: [&str; 6] = [
    "issue-comment-created",
    "review-comment-created",
    "review-submitted",
    "review-approved",
    "review-changes-requested",
    "review-dismissed",
];

/// Looks up a collaborator's permission level on a repository.
///
/// Returns `None` when the lookup fails, times out, or the login is not a collaborator.
/// Callers own the timeout and cache; this trait only reports the resolved level.
pub trait CollaboratorPermissions {
    fn collaborator_permission(
        &self,
        installation_id: f64,
        repository: &str,
        login: &str,
    ) -> Option<String>;
}

/// The GitHub context sender authorization needs.
pub struct GithubContext<'a> {
    pub identity: &'a GithubAppIdentity,
    pub slug: Option<&'a str>,
    pub extra_authorized_bots: &'a [&'a str],
    pub permissions: &'a dyn CollaboratorPermissions,
}

/// Whether the notification's sender may trigger it.
///
/// Non-gated kinds always pass. Factory's own App, and bots on the authorized list,
/// pass without a collaborator lookup. Humans must hold admin, maintain, or write.
pub fn is_authorized_sender(
    notification: &Notification<'_>,
    github: Option<&GithubContext<'_>>,
) -> bool {
    if !AUTHOR_GATED_KINDS.contains(&notification.kind.as_str()) {
        return true;
    }
    let Some(sender) = notification.metadata.sender.as_deref() else {
        return false;
    };
    let Some(repository) = notification.metadata.repository.as_deref() else {
        return false;
    };
    let identity = github.map(|github| github.identity);
    if identity.is_some_and(|identity| identity.matches(sender))
        || is_factory_app_sender(Some(sender), github.and_then(|github| github.slug))
    {
        return true;
    }

    if is_bot_sender(notification) {
        let normalized_sender = sender.to_lowercase();
        let bots =
            resolve_authorized_bots(github.map_or(&[][..], |github| github.extra_authorized_bots));
        return bots.iter().any(|bot| bot == &normalized_sender);
    }

    let Some(github) = github else {
        return false;
    };
    github
        .permissions
        .collaborator_permission(notification.target.installation_id, repository, sender)
        .is_some_and(|permission| AUTHORIZED_PERMISSIONS.contains(&js_trim(&permission)))
}

/// Whether the sender is a bot: GitHub's `bot` sender type, or a `[bot]` login (`webhook.js`
/// `isAuthorizedGithubSender`).
pub fn is_bot_sender(notification: &Notification<'_>) -> bool {
    notification
        .metadata
        .sender_type
        .as_deref()
        .is_some_and(|sender_type| sender_type.to_lowercase() == "bot")
        || notification
            .metadata
            .sender
            .as_deref()
            .is_some_and(|sender| sender.to_lowercase().ends_with("[bot]"))
}
