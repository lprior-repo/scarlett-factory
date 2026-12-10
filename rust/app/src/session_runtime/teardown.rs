//! The app's side of the native `LiveSessionController`: what deleting or re-identifying a live
//! session does to it. The controller shares the registry's store, so it acts on the sessions
//! the registry tracks.

use std::sync::Arc;

use factory_live_sessions::live_runs::{LiveRunRegistry, LiveSessionController};
use factory_live_sessions::live_session_controller::{NativeLiveSessions, SessionHost};

use super::{LiveSession, SessionRegistry};

/// Applies the controller's session operations to the app's live sessions.
pub struct AppHost;

impl SessionHost<Arc<LiveSession>> for AppHost {
    fn abort_local(&self, session: &mut Arc<LiveSession>) {
        session.abort_local();
    }

    /// The controller ends the thread's runs with `finish_thread` right after this call.
    async fn clear_and_release_lock(&self, _thread_id: &str) -> Result<(), String> {
        Ok(())
    }

    fn set_resource_id(&self, session: &mut Arc<LiveSession>, resource_id: &str) {
        session.set_resource_id(resource_id);
    }

    /// The app registers no deleted listeners, so there is nothing to notify.
    fn session_deleted(&self, _session: &Arc<LiveSession>) {}
}

/// The controller over the registry's sessions and this process's runs.
pub fn live_session_controller(
    registry: &SessionRegistry,
    runs: Arc<LiveRunRegistry>,
) -> Arc<dyn LiveSessionController> {
    Arc::new(NativeLiveSessions::new(AppHost, runs, registry.store()))
}
