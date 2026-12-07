//! Routes controller events to the stream subscribers of one session.
//!
//! Each subscriber receives only the events published for its own session,
//! in publish order, and only those published after it subscribed (no
//! replay). A subscription is checked against the session's owning tenant
//! first; a foreign or unknown session answers `NotFound`. Delivery and
//! removal follow `fanout::Fanout` (the original's `EventEmitterPubSub`).

use crate::event::{ControllerEvent, StreamError};
use crate::fanout::{Delivery, Fanout, SubscriptionId};

/// Maps a session id to its owning tenant. Session creation lives outside
/// this crate; this trait is the only thing the stream needs from it.
pub trait SessionOwners {
    fn tenant_of(&self, session_id: &str) -> Option<String>;
}

#[derive(Default)]
pub struct SessionHub {
    fanout: Fanout<ControllerEvent>,
}

impl SessionHub {
    pub fn new() -> Self {
        Self::default()
    }

    /// Subscribes `sink` to the live events of `session_id` on behalf of
    /// `tenant`. The sink is called synchronously from `publish`.
    pub fn subscribe<F>(
        &self,
        owners: &dyn SessionOwners,
        tenant: &str,
        session_id: &str,
        sink: F,
    ) -> Result<SubscriptionId, StreamError>
    where
        F: Fn(&ControllerEvent) -> Result<(), String> + Send + Sync + 'static,
    {
        if owners.tenant_of(session_id).as_deref() != Some(tenant) {
            return Err(StreamError::NotFound);
        }
        Ok(self.fanout.subscribe(session_id, sink))
    }

    /// Removes a subscription. Only an explicit unsubscribe removes one.
    pub fn unsubscribe(&self, session_id: &str, id: SubscriptionId) -> bool {
        self.fanout.unsubscribe(session_id, id)
    }

    /// Delivers `event` to the session's subscribers.
    pub fn publish(&self, session_id: &str, event: &ControllerEvent) -> Delivery {
        self.fanout.publish(session_id, event)
    }
}
