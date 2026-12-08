//! Which thread and memory resource a resumed session recovers onto, from the original's
//! `getSession` (routes-BZIBhu2P.mjs:7382). A live session wins; otherwise the stored thread
//! under the same id is looked up and, when it exists, the session is bound to that thread.

use crate::Thread;

/// The resource and thread a session is created with when resumed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecoveredSession {
    pub resource_id: String,
    /// The thread the session is bound to. Only a stored thread under the session id binds one.
    pub thread_id: Option<String>,
}

/// Mirrors `controller.createSession({ resourceId, threadId, resumeOnly })` in `getSession`.
///
/// `live_resource_id` is `Some` when a live session exists under `session_id`, carrying its
/// resource id; the thread is then not looked up. `thread` is the stored thread under
/// `session_id`, or `None` when none exists. `resourceId` is the live session's resource, else
/// the thread's, else the session id itself.
pub fn recover_session(
    live_resource_id: Option<&str>,
    thread: Option<&Thread>,
    session_id: &str,
) -> RecoveredSession {
    let thread = match live_resource_id {
        Some(_) => None,
        None => thread,
    };
    let resource_id = live_resource_id
        .or_else(|| thread.and_then(|thread| thread.resource_id.as_deref()))
        .unwrap_or(session_id)
        .to_owned();
    RecoveredSession {
        resource_id,
        thread_id: thread.map(|_| session_id.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread(resource: Option<&str>) -> Thread {
        Thread {
            id: "s1".to_owned(),
            resource_id: resource.map(str::to_owned),
            updated_at_ms: 0,
        }
    }

    #[test]
    fn a_live_session_wins_and_binds_no_thread() {
        let stored = thread(Some("stored-resource"));
        assert_eq!(
            recover_session(Some("live-resource"), Some(&stored), "s1"),
            RecoveredSession {
                resource_id: "live-resource".to_owned(),
                thread_id: None,
            }
        );
    }

    #[test]
    fn a_stored_thread_binds_the_session_and_supplies_the_resource() {
        let stored = thread(Some("stored-resource"));
        assert_eq!(
            recover_session(None, Some(&stored), "s1"),
            RecoveredSession {
                resource_id: "stored-resource".to_owned(),
                thread_id: Some("s1".to_owned()),
            }
        );
    }

    #[test]
    fn a_stored_thread_without_a_resource_falls_back_to_the_session_id() {
        let stored = thread(None);
        assert_eq!(
            recover_session(None, Some(&stored), "s1"),
            RecoveredSession {
                resource_id: "s1".to_owned(),
                thread_id: Some("s1".to_owned()),
            }
        );
    }

    #[test]
    fn no_live_session_and_no_thread_recovers_nothing_but_the_session_id() {
        assert_eq!(
            recover_session(None, None, "s1"),
            RecoveredSession {
                resource_id: "s1".to_owned(),
                thread_id: None,
            }
        );
    }
}
