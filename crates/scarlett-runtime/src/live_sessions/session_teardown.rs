use crate::live_sessions::live_sessions::{LiveSession, LiveSessions};

pub fn delete_session<S, E>(
    registry: &mut LiveSessions<S>,
    session_id: &str,
    teardown: impl FnOnce(&mut S) -> Result<(), E>,
    notify_deleted: impl FnOnce(&S),
) -> Result<bool, E>
where
    S: LiveSession,
{
    let Some(session) = registry.session_mut(session_id) else {
        return Ok(false);
    };
    let outcome = teardown(session);
    if let Some(session) = registry.untrack(session_id) {
        notify_deleted(&session);
    }
    outcome.map(|()| true)
}
