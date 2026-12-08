//! Port of `AgentController.deleteSession` teardown ordering over the live-session registry
//! (`live_sessions::LiveSessions`). Thread lock release and the host's session abort are
//! supplied by the caller in `teardown`; this module fixes when they run relative to the
//! registry entry and the deleted notification.
//!
//! The JS guard against a re-entrant delete (`#deletionsInProgress`) has no Rust equivalent
//! here: `teardown` gets only `&mut S`, so it cannot reach the registry to re-enter.

use crate::live_sessions::{LiveSession, LiveSessions};

/// Tear down the tracked session `session_id`, returning `Ok(false)` when none is tracked.
///
/// Order, as in the JS `deleteSession`: `teardown` runs while the session is still
/// tracked; the session is then untracked and `notify_deleted` fires, whether `teardown`
/// failed or not. A `teardown` failure is returned after both.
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
