use serde_json::json;

use crate::feed::broker::{Broker, BrokerError, Subscription};
use crate::feed::event::Event;
use crate::feed::topic::{DISPATCH_WAKE_EVENT, DISPATCH_WAKE_TOPIC};

pub const PUBLISH_WARNING: &str = "[Factory] Failed to publish a dispatcher wake";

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

pub struct DispatchWakeSubscription {
    subscription: Subscription,
    origin: String,
}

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
    pub fn drain_wakes(&self) -> usize {
        std::iter::from_fn(|| self.subscription.try_next())
            .take(super::broker::EVENT_CAPACITY)
            .filter(|event| event.run_id.as_deref() != Some(self.origin.as_str()))
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::{publish_dispatch_wake, subscribe_dispatch_wakes};
    use crate::feed::memory_broker::MemoryBroker;

    #[test]
    fn interleaved_own_echoes_leave_exactly_the_peer_wakes() {
        let broker = MemoryBroker::new();
        let wakes = subscribe_dispatch_wakes(&broker, "replica-a").expect("wake subscription");
        publish_dispatch_wake(&broker, "replica-a").expect("own wake publishes");
        publish_dispatch_wake(&broker, "replica-b").expect("peer wake publishes");
        publish_dispatch_wake(&broker, "replica-a").expect("own wake publishes");
        assert_eq!(wakes.drain_wakes(), 1);
        assert_eq!(wakes.drain_wakes(), 0);
    }
}
