//! Event-side intake helpers (`boards/intake-routing.js`): whether a board's routes own an event,
//! and whether a pull request event is one no trusted actor vouches for. Pure over the event kind,
//! the actor's and pull request's trust, and the card's source kind.

use crate::intake_routes::IntakeRoute;

/// Whether the event type names a pull request event (`isPullRequestEvent`).
pub fn is_pull_request_event(kind: &str) -> bool {
    kind.starts_with("pull_request.")
}

/// Merging or closing settles a pull request whoever its author is (`SETTLING_PULL_REQUEST_EVENTS`).
pub fn is_settling_pull_request_event(kind: &str) -> bool {
    matches!(kind, "pull_request.merged" | "pull_request.closed")
}

/// Whether any board route, enabled or not, handles the event: then the routes own it
/// (`routesHandleEvent`).
pub fn routes_handle_event(routes: &[IntakeRoute], event_kind: &str, board_id: &str) -> bool {
    routes.iter().any(|route| {
        route.target.board_key == board_id && route.on.iter().any(|on| on == event_kind)
    })
}

/// Whether the event is a pull request event that no trusted actor vouches for, and that doesn't
/// settle the pull request (`untrustedPullRequestEvent`). `actor_trusted` is the event's
/// `actorTrusted`; anything but `true` is untrusted.
pub fn untrusted_pull_request_event(kind: &str, actor_trusted: Option<bool>) -> bool {
    is_pull_request_event(kind)
        && !is_settling_pull_request_event(kind)
        && actor_trusted != Some(true)
}

/// Whether the event is an outside author's pull request event on an issue's card
/// (`untrustedLinkedPullRequestEvent`). `card_source_kind` is the card's `source.kind`, if it has
/// one; `pull_request_trusted` is the event's `pullRequestTrusted`.
pub fn untrusted_linked_pull_request_event(
    kind: &str,
    card_source_kind: Option<&str>,
    pull_request_trusted: Option<bool>,
) -> bool {
    card_source_kind != Some("pull_request")
        && is_pull_request_event(kind)
        && !is_settling_pull_request_event(kind)
        && pull_request_trusted != Some(true)
}
