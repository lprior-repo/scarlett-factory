//! Topic names and event type names used on the Factory pubsub bus.

/// One topic for every project's board changes (`BOARD_CHANGES_TOPIC`).
pub const BOARD_CHANGES_TOPIC: &str = "factory.board-changes";
/// One topic for every project's dispatcher wake-ups (`DISPATCH_WAKE_TOPIC`).
pub const DISPATCH_WAKE_TOPIC: &str = "factory.dispatch";

/// Event type for a move's answer (`FEED_MOVE_EVENT`).
pub const FEED_MOVE_EVENT: &str = "factory.feed.move";
/// Event type for a feed touch (`factory.feed.touched`).
pub const FEED_TOUCHED_EVENT: &str = "factory.feed.touched";
/// Event type for a board change (`factory.board.changed`).
pub const BOARD_CHANGED_EVENT: &str = "factory.board.changed";
/// Event type for a dispatcher wake (`factory.dispatch.wake`).
pub const DISPATCH_WAKE_EVENT: &str = "factory.dispatch.wake";
/// One topic for every project's session-list changes (`SESSION_LIST_CHANGES_TOPIC`).
pub const SESSION_LIST_CHANGES_TOPIC: &str = "factory.session-list-changes";
/// Event type for a session-list change (`factory.session-list.changed`).
pub const SESSION_LIST_CHANGED_EVENT: &str = "factory.session-list.changed";

/// The scope a publication or a subscription is about: one Factory project of
/// one organization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    pub org_id: String,
    pub factory_project_id: String,
}

/// The per-project feed topic (`feedTopic`): `factory.feed.{org}.{project}`.
pub fn feed_topic(org_id: &str, factory_project_id: &str) -> String {
    format!("factory.feed.{org_id}.{factory_project_id}")
}
