//! The session plan of `createChannelSessionResolver` (slack.js).
//!
//! The original picks the stored thread, resolves the Factory session the
//! thread belongs to, refuses a thread named after a session it cannot claim,
//! and creates the session with the project tag when the session row has one.
//! The planning is pure here; the controller's `createSession` call is the
//! caller's I/O and receives the returned plan.

use crate::association::{
    Resolved, RunBindings, SessionStore, ThreadRef, ThreadStore, slack_thread_session_id,
};

/// The session the controller should create for a Slack thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedSession {
    pub id: String,
    pub owner_id: String,
    pub resource_id: String,
    pub thread_id: String,
    /// `tags.factoryProjectId`, set only when the session row has a non-empty project.
    pub factory_project_id: Option<String>,
}

/// Refusals of the channel session resolver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelSessionError {
    /// The thread is named after a Factory session it does not belong to.
    Unclaimed { thread_id: String },
}

impl std::fmt::Display for ChannelSessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unclaimed { thread_id } => write!(
                f,
                "Slack thread {thread_id} is named after a Factory session it doesn't belong to."
            ),
        }
    }
}

impl std::error::Error for ChannelSessionError {}

/// The thread the resolver reasons about. It is the thread itself when it is
/// stamped with a Factory session or lives in a `channel:` resource; otherwise
/// the thread as the controller now holds it, falling back to the given thread.
#[must_use]
pub fn pick_stored_thread(thread: &ThreadRef, queried: Option<ThreadRef>) -> ThreadRef {
    let stamped = thread
        .factory_session_id
        .as_deref()
        .is_some_and(|id| !id.is_empty());
    if stamped || thread.resource_id.starts_with("channel:") {
        return thread.clone();
    }
    queried.unwrap_or_else(|| thread.clone())
}

/// Plan the session for `thread`. `queried` is the controller's view of the
/// thread (`queryThreadById`), if it has one.
///
/// A session that does not resolve falls back to the thread's own resource id,
/// read from the given thread and not from the stored one.
pub fn plan_channel_session(
    sessions: &impl SessionStore,
    threads: &impl ThreadStore,
    runs: &impl RunBindings,
    controller_id: &str,
    thread: &ThreadRef,
    queried: Option<ThreadRef>,
) -> Result<PlannedSession, ChannelSessionError> {
    let stored = pick_stored_thread(thread, queried);
    let session_id = match slack_thread_session_id(sessions, threads, runs, &stored) {
        Some(Resolved::Unclaimed) => {
            return Err(ChannelSessionError::Unclaimed {
                thread_id: thread.id.clone(),
            });
        }
        Some(Resolved::Session(id)) => id,
        None => thread.resource_id.clone(),
    };
    let row = if session_id.starts_with("channel:") || !sessions.has_source_control(&session_id) {
        None
    } else {
        sessions.session_by_id(&session_id)
    };
    let factory_project_id = row
        .and_then(|row| row.factory_project_id)
        .filter(|project| !project.is_empty());
    Ok(PlannedSession {
        id: session_id,
        owner_id: controller_id.to_owned(),
        resource_id: thread.resource_id.clone(),
        thread_id: thread.id.clone(),
        factory_project_id,
    })
}
