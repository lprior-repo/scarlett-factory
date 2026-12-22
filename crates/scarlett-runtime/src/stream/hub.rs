use crate::stream::event::{ControllerEvent, StreamError};
use crate::stream::fanout::{Delivery, Fanout, SubscriptionId};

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

    pub fn unsubscribe(&self, session_id: &str, id: SubscriptionId) -> bool {
        self.fanout.unsubscribe(session_id, id)
    }

    pub fn publish(&self, session_id: &str, event: &ControllerEvent) -> Delivery {
        self.fanout.publish(session_id, event)
    }
}
