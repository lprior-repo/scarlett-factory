//! Cross-replica dispatcher wake-ups (`dispatch-wake.js`). Any replica's
//! dispatcher claims across every project, so the topic is global; a replica
//! skips its own echo because it already woke its dispatcher directly.

use serde_json::json;

use crate::broker::{Broker, BrokerError, Subscription};
use crate::event::Event;
use crate::topic::{DISPATCH_WAKE_EVENT, DISPATCH_WAKE_TOPIC};

/// The console line the original logs when a dispatcher wake fails to publish.
pub const PUBLISH_WARNING: &str = "[Factory] Failed to publish a dispatcher wake";

/// `publishDispatchWake`. `origin` is the publishing replica's id.
pub fn publish_dispatch_wake(broker: &dyn Broker, origin: &str) -> Result<(), BrokerError> {
    broker.publish(
        DISPATCH_WAKE_TOPIC,
        Event {
            event_type: DISPATCH_WAKE_EVENT.to_owned(),
            run_id: Some(origin.to_owned()),
            data: Some(json!({})),
        },
    )
}

/// Wake-ups from other replicas. Dropping it unsubscribes.
pub struct DispatchWakeSubscription {
    subscription: Subscription,
    origin: String,
}

/// `subscribeDispatchWakes` from the latest point, skipping this replica's own.
pub fn subscribe_dispatch_wakes(
    broker: &dyn Broker,
    origin: &str,
) -> Result<DispatchWakeSubscription, BrokerError> {
    Ok(DispatchWakeSubscription {
        subscription: broker.subscribe(DISPATCH_WAKE_TOPIC)?,
        origin: origin.to_owned(),
    })
}

impl DispatchWakeSubscription {
    /// How many wakes arrived from other replicas since the last drain. The
    /// event type is not checked: any event whose `runId` differs wakes.
    pub fn drain_wakes(&self) -> usize {
        self.subscription
            .drain()
            .iter()
            .filter(|event| event.run_id.as_deref() != Some(self.origin.as_str()))
            .count()
    }
}
