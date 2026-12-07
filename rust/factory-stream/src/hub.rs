//! Routes controller events to the stream subscribers of one session.
//!
//! Each subscriber receives only the events published for its own session,
//! in publish order, and only those published after it subscribed (no
//! replay). A subscription is checked against the session's owning tenant
//! first; a foreign or unknown session answers `NotFound`.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::event::{ControllerEvent, StreamError};

/// Maps a session id to its owning tenant. Session creation lives outside
/// this crate; this trait is the only thing the stream needs from it.
pub trait SessionOwners {
    fn tenant_of(&self, session_id: &str) -> Option<String>;
}

#[derive(Default)]
pub struct SessionHub {
    subscribers: Mutex<HashMap<String, Vec<Sender<ControllerEvent>>>>,
}

impl SessionHub {
    pub fn new() -> Self {
        Self::default()
    }

    /// Opens a live subscription for `session_id` on behalf of `tenant`.
    pub fn subscribe(
        &self,
        owners: &dyn SessionOwners,
        tenant: &str,
        session_id: &str,
    ) -> Result<Receiver<ControllerEvent>, StreamError> {
        if owners.tenant_of(session_id).as_deref() != Some(tenant) {
            return Err(StreamError::NotFound);
        }
        let (sender, receiver) = channel();
        self.lock()
            .entry(session_id.to_owned())
            .or_default()
            .push(sender);
        Ok(receiver)
    }

    /// Delivers `event` to the session's live subscribers and returns how
    /// many took it. Subscribers whose receiver is gone are dropped.
    pub fn publish(&self, session_id: &str, event: &ControllerEvent) -> usize {
        let mut subscribers = self.lock();
        let Some(senders) = subscribers.get_mut(session_id) else {
            return 0;
        };
        senders.retain(|sender| sender.send(event.clone()).is_ok());
        let delivered = senders.len();
        if senders.is_empty() {
            subscribers.remove(session_id);
        }
        delivered
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, Vec<Sender<ControllerEvent>>>> {
        self.subscribers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}
