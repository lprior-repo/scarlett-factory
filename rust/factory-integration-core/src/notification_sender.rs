//! Seam between a provider-triggered notification and the live session runtime.
//!
//! Port of `#sendNotificationSignalBatch` / `sendNotificationSignal` in the shipped
//! core (`run-registry-CCh16a_c.js`) and `sendNotificationSignal` on the agent
//! controller (`agent-controller-uT4kW9LT.js`). The caller owns the async dispatch,
//! foreign-key and tenant context; the implementation owns the current-thread
//! session, auth, active/idle policy and the persisted+accepted boundary.

use serde_json::Value;

use crate::Failure;
use crate::subscription_session::RequestUser;

/// Notification priority, as stored in `mastra_notifications.priority`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Priority {
    Low,
    Medium,
    High,
}

/// The `ifActive` policy: what happens when the thread already has a run.
/// `Deliver` joins the active run; `Persist` stores the record and waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveBehavior {
    Deliver,
    Persist,
}

/// The `ifIdle` policy: what happens when the thread has no active run.
/// `Wake` starts a run; `Persist` stores the record; `Discard` drops it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleBehavior {
    Wake,
    Persist,
    Discard,
}

/// The notification record a provider hands over. `id` and `created_at_ms`
/// are assigned by the persistence layer before the sender runs.
#[derive(Debug, Clone, PartialEq)]
pub struct NotificationInput {
    pub id: String,
    pub source: String,
    pub kind: String,
    pub priority: Priority,
    pub content: String,
    pub metadata: Value,
    pub created_at_ms: u64,
}

/// Where a notification is delivered: the current-thread session, the request
/// user it runs under, and the scopes an active run must hold.
#[derive(Debug, Clone, Copy)]
pub struct NotificationTarget<'a> {
    pub session_id: &'a str,
    pub thread_id: &'a str,
    pub resource_id: &'a str,
    pub user: &'a RequestUser,
    pub scopes: &'a [String],
    pub require_claimed_owner: bool,
    pub active: ActiveBehavior,
    pub idle: IdleBehavior,
}

/// Result once a notification has been persisted and the runtime accepted it.
/// `Blocked` means the runtime refused it, for example a scope mismatch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Acceptance {
    Delivered { run_id: Option<String> },
    Persisted,
    Discarded { reason: String },
    Deferred { deliver_at_ms: u64 },
    Blocked { reason: String },
}

/// Sends one notification to a session's thread. Implementations must not return
/// `Ok` before the record is persisted and the signal is accepted.
pub trait NotificationSender {
    fn send_notification(
        &self,
        notification: &NotificationInput,
        target: &NotificationTarget<'_>,
    ) -> impl Future<Output = Result<Acceptance, Failure>> + Send;
}
