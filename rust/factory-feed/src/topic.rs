pub const BOARD_CHANGES_TOPIC: &str = "factory.board-changes";
pub const DISPATCH_WAKE_TOPIC: &str = "factory.dispatch";

pub const FEED_MOVE_EVENT: &str = "factory.feed.move";
pub const FEED_TOUCHED_EVENT: &str = "factory.feed.touched";
pub const BOARD_CHANGED_EVENT: &str = "factory.board.changed";
pub const DISPATCH_WAKE_EVENT: &str = "factory.dispatch.wake";
/// One topic for every project's session-list changes (`SESSION_LIST_CHANGES_TOPIC`).
pub const SESSION_LIST_CHANGES_TOPIC: &str = "factory.session-list-changes";
/// Event type for a session-list change (`factory.session-list.changed`).
pub const SESSION_LIST_CHANGED_EVENT: &str = "factory.session-list.changed";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    pub org_id: String,
    pub factory_project_id: String,
}

pub fn feed_topic(org_id: &str, factory_project_id: &str) -> String {
    format!("factory.feed.{org_id}.{factory_project_id}")
}
