//! Port of the Factory live-board pubsub topology and the project feed SSE
//! route (`feed-events.js`, `board-changes.js`, `dispatch-wake.js`,
//! `routes/feed-events.js` in the original `@mastra/factory` package).
//! Capture method and the not-ported list: rust/MAP.md ("factory-feed").

pub mod board_changes;
pub mod broker;
pub mod dispatch_wake;
pub mod event;
pub mod feed;
pub mod memory_broker;
pub mod session_list_changes;
pub mod topic;
